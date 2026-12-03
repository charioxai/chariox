import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { accessSync, constants as fsConstants } from "node:fs";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import vm from "node:vm";

import { AppTabs } from "./browser-controller-apps.mjs";
import {
  decodeBlinkSerializedValue,
  decodeChromiumIdbStringKey,
  decodeStructuredRecoveryValue,
  readProfileDraftsFromDisk,
} from "./browser-controller-app-cutover.mjs";
import { resolveColdProfileDir } from "./linux-browser-user.mjs";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";
import { handleBrowserControllerRequest } from "./browser-controller.mjs";

const asset = (path, body, content_type = "text/html") => ({
  path,
  content_type,
  body_base64: Buffer.from(body).toString("base64"),
});

function sha256Hex(buf) {
  return createHash("sha256").update(buf).digest("hex");
}

function encodeVarint(n) {
  const bytes = [];
  let v = n;
  while (v >= 0x80) {
    bytes.push((v & 0x7f) | 0x80);
    v = Math.floor(v / 128);
  }
  bytes.push(v);
  return Buffer.from(bytes);
}

/** Builds a minimal real LevelDB WriteBatch .log file containing Put records. */
function buildLevelDbLog(entries, startSeq = 1) {
  const ops = [];
  for (const { key, value, type = 1 } of entries) {
    const kBuf = Buffer.isBuffer(key) ? key : Buffer.from(key);
    if (type === 1) {
      const vBuf = Buffer.isBuffer(value) ? value : Buffer.from(value);
      ops.push(Buffer.concat([Buffer.from([1]), encodeVarint(kBuf.length), kBuf, encodeVarint(vBuf.length), vBuf]));
    } else {
      ops.push(Buffer.concat([Buffer.from([0]), encodeVarint(kBuf.length), kBuf]));
    }
  }
  const header = Buffer.alloc(12);
  header.writeBigUInt64LE(BigInt(startSeq), 0);
  header.writeUInt32LE(entries.length, 8);
  const batch = Buffer.concat([header, ...ops]);
  const recHeader = Buffer.alloc(7);
  recHeader.writeUInt32LE(0, 0); // CRC not checked by reader
  recHeader.writeUInt16LE(batch.length, 4);
  recHeader[6] = 1; // FULL record
  return Buffer.concat([recHeader, batch]);
}

/** Builds a minimal Snappy-compressed stream (literal-only for deterministic verification). */
function snappyCompressLiteral(raw) {
  const len = raw.length;
  const parts = [encodeVarint(len)];
  let pos = 0;
  while (pos < len) {
    const chunk = raw.subarray(pos, Math.min(pos + 60, len));
    parts.push(Buffer.from([(chunk.length - 1) << 2]), chunk);
    pos += chunk.length;
  }
  return Buffer.concat(parts);
}

/** Builds a minimal valid LevelDB .ldb SSTable with Snappy-compressed data block. */
function buildLevelDbTable(entries) {
  const sorted = [...entries].sort((a, b) => Buffer.compare(a.key, b.key));
  const dataParts = [];
  for (const { key, value, seq = 1, type = 1 } of sorted) {
    const tag = Buffer.alloc(8);
    tag.writeBigUInt64LE((BigInt(seq) << 8n) | BigInt(type), 0);
    const ikey = Buffer.concat([key, tag]);
    dataParts.push(Buffer.concat([encodeVarint(0), encodeVarint(ikey.length), encodeVarint(value.length), ikey, value]));
  }
  const restartTrailer = Buffer.alloc(8);
  restartTrailer.writeUInt32LE(0, 0);
  restartTrailer.writeUInt32LE(1, 4);
  const dataBlockRaw = Buffer.concat([...dataParts, restartTrailer]);
  const dataBlockCompressed = snappyCompressLiteral(dataBlockRaw);
  const dataSection = Buffer.concat([dataBlockCompressed, Buffer.from([1, 0, 0, 0, 0])]); // type=1 (snappy) + 4B crc

  const handleBuf = Buffer.concat([encodeVarint(0), encodeVarint(dataBlockCompressed.length)]);
  const idxKey = Buffer.from("z");
  const idxEntry = Buffer.concat([encodeVarint(0), encodeVarint(idxKey.length), encodeVarint(handleBuf.length), idxKey, handleBuf]);
  const idxBlock = Buffer.concat([idxEntry, restartTrailer]);
  const idxOffset = dataSection.length;
  const idxSection = Buffer.concat([idxBlock, Buffer.from([0, 0, 0, 0, 0])]); // uncompressed

  const footer = Buffer.alloc(48);
  const metaHandle = Buffer.concat([encodeVarint(0), encodeVarint(0)]);
  const idxHandle = Buffer.concat([encodeVarint(idxOffset), encodeVarint(idxBlock.length)]);
  Buffer.concat([metaHandle, idxHandle]).copy(footer, 0);
  footer.writeUInt32LE(0x8b80fb57, 40);
  footer.writeUInt32LE(0xdb477524, 44);

  return Buffer.concat([dataSection, idxSection, footer]);
}

/** Encodes a real Chromium IndexedDB ObjectStoreDataKey string key (KeyPrefix + 0x01 + varint + UTF-16BE). */
function encodeChromiumIdbStringKey(str, dbId = 1, osId = 1) {
  const utf16be = Buffer.alloc(str.length * 2);
  for (let i = 0; i < str.length; i++) {
    const code = str.charCodeAt(i);
    utf16be[i * 2] = (code >> 8) & 0xff;
    utf16be[i * 2 + 1] = code & 0xff;
  }
  return Buffer.concat([
    Buffer.from([0x00, dbId, osId, 1, 0x01]),
    encodeVarint(str.length),
    utf16be,
  ]);
}

/** Encodes a plain JS string-valued object using current Chromium Blink (0xFF 0x15 + 0xFE trailer) + V8 ValueSerializer wire format. */
function encodeBlinkSerializedObject(obj, version = 2) {
  const parts = [
    encodeVarint(version),
    Buffer.from([0xff, 0x15, 0xfe, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0x10, 0x6f]),
  ];
  const entries = Object.entries(obj);
  const encodeStr = (s) => {
    let ascii = true;
    for (let i = 0; i < s.length; i++) {
      if (s.charCodeAt(i) > 0xff) { ascii = false; break; }
    }
    if (ascii) {
      const b = Buffer.from(s, "latin1");
      return Buffer.concat([Buffer.from([0x22]), encodeVarint(b.length), b]);
    }
    const b = Buffer.from(s, "utf16le");
    // Include V8 0x00 kPadding alignment byte before TwoByteString ('c'), matching real Chromium output.
    return Buffer.concat([Buffer.from([0x00, 0x63]), encodeVarint(b.length), b]);
  };
  for (const [k, v] of entries) {
    parts.push(encodeStr(k), encodeStr(String(v)));
  }
  parts.push(Buffer.from([0x7b]), encodeVarint(entries.length));
  return Buffer.concat(parts);
}

// Real LevelDB WAL (`000003.log`) captured verbatim from Google Chrome 158.0.8127.89
// writing both a dirty draft (`chariox.form-draft.v1:/` -> `buy milk` + `café 日本語`)
// and a cleared `{}` tombstone (`chariox.form-draft.v1:/cleared` -> `{}`) into
// `Default/IndexedDB/https_app.todo.invalid_0.indexeddb.leveldb`.
const REAL_CHROME_158_IDB_LOG = Buffer.from(
  "f2882016170001010000000000000001000000010600000000320002080169683e5222000102000000000000000200000001050000000000010501050000000002051500000010126c0a0c8c0001040000000000000004000000010500000000010101016100000000c91a00680074007400700073005f006100700070002e0074006f0064006f002e0069006e00760061006c00690064005f0030004000311300630068006100720069006f0078002d0066006f0072006d002d006400720061006600740073010101050001000004010001050001000005010231fdcac3570001080000000000000003000000010500010000040101010700000000320100190a1712150a1363686172696f782d666f726d2d647261667473011000000000320200007fffffffffffffff0c0a0a0a050001000004120100d5a62a8ccf01010b00000000000000150000000105000100000301010107000100003201000c00640072006100660074007301070001000032010103000000010700010000320102010001070001000032010301000107000100003201040101010700010000320105011e01070001000032010601000107000100003201070101011200010000c806006400720061006600740073010101070000000032010000011000000000320200007ffffffffffffffe0912070a050001000003011000000000320200007ffffffffffffffd0b12090a0700010000320100011000000000320200007ffffffffffffffc0b12090a0700010000320101011000000000320200007ffffffffffffffb0b12090a0700010000320102011000000000320200007ffffffffffffffa0b12090a0700010000320103011000000000320200007ffffffffffffff90b12090a0700010000320104011000000000320200007ffffffffffffff80b12090a0700010000320105011000000000320200007ffffffffffffff70b12090a0700010000320106011000000000320200007ffffffffffffff60b12090a0700010000320107011000000000320200007ffffffffffffff51612140a1200010000c806006400720061006600740073aecb8709db000120000000000000000c000000001000000000320200007ffffffffffffff5001000000000320200007ffffffffffffff6001000000000320200007ffffffffffffff7001000000000320200007ffffffffffffff8001000000000320200007ffffffffffffff9001000000000320200007ffffffffffffffa001000000000320200007ffffffffffffffb001000000000320200007ffffffffffffffc001000000000320200007ffffffffffffffd001000000000320200007ffffffffffffffe001000000000320200007fffffffffffffff000700000000320100d03a2a1d5e01012c00000000000000050000000107000100003201040102013400010101011700630068006100720069006f0078002e0066006f0072006d002d00640072006100660074002e00760031003a002f6902ff15fe000000000000000000000000ff106f22185b22666f726d222c22494e505554222c227469746c65225d2208627579206d696c6b221b5b22666f726d222c225445585441524541222c226e6f746573225d006310630061006600e9002000e5652c679e8a7b02010700000000320101310a1712150a1363686172696f782d666f726d2d6472616674730a16080112120a1000000000000000010000000000000001011000000000320201007fffffffffffffff0e0a0c0a0700010000320104120101011000000000320201007ffffffffffffffe3812360a3400010101011700630068006100720069006f0078002e0066006f0072006d002d00640072006100660074002e00760031003a002f431e54cc8f0001310000000000000002000000013400010102011700630068006100720069006f0078002e0066006f0072006d002d00640072006100660074002e00760031003a002f0102011000000000320201007ffffffffffffffd3812360a3400010102011700630068006100720069006f0078002e0066006f0072006d002d00640072006100660074002e00760031003a002f20e057eeeb00013300000000000000040000000107000100003201040103014200010101011e00630068006100720069006f0078002e0066006f0072006d002d00640072006100660074002e00760031003a002f0063006c006500610072006500641503ff15fe000000000000000000000000ff106f7b00011000000000320201007ffffffffffffffc0e0a0c0a0700010000320104120102011000000000320201007ffffffffffffffb4612440a4200010101011e00630068006100720069006f0078002e0066006f0072006d002d00640072006100660074002e00760031003a002f0063006c0065006100720065006469b758f0b50001370000000000000003000000014200010102011e00630068006100720069006f0078002e0066006f0072006d002d00640072006100660074002e00760031003a002f0063006c00650061007200650064010301070000000032010100011000000000320201007ffffffffffffffa4612440a4200010102011e00630068006100720069006f0078002e0066006f0072006d002d00640072006100660074002e00760031003a002f0063006c00650061007200650064430908e18100013a0000000000000007000000001000000000320201007ffffffffffffffa001000000000320201007ffffffffffffffb001000000000320201007ffffffffffffffc001000000000320201007ffffffffffffffd001000000000320201007ffffffffffffffe001000000000320201007fffffffffffffff000700000000320101",
  "hex",
);

/** Minimal synchronous-like IndexedDB double for testing browser-app-drafts.mjs inside vm. */
function makeFakeIndexedDb({ failCommit = false, failOpen = false, initial = null } = {}) {
  const store = new Map();
  if (initial) {
    for (const [k, v] of Object.entries(initial)) store.set(k, v);
  }
  const makeReq = (fn) => {
    const req = {};
    queueMicrotask(() => fn(req));
    return req;
  };
  return {
    store,
    indexedDB: {
      open() {
        return makeReq((req) => {
          if (failOpen) { req.onerror?.(new Error("idb open failed")); return; }
          const db = {
            objectStoreNames: { contains: (n) => n === "drafts" },
            createObjectStore() {},
            close() {},
            transaction(_name, mode) {
              const tx = {};
              tx.objectStore = () => ({
                get(key) {
                  return makeReq((getReq) => {
                    getReq.result = store.get(key);
                    getReq.onsuccess?.();
                  });
                },
                put(value, key) {
                  queueMicrotask(() => {
                    if (failCommit) {
                      tx.onerror?.(new Error("disk full"));
                      return;
                    }
                    store.set(key, value);
                    tx.oncomplete?.();
                  });
                },
                openCursor() {
                  const entries = [...store.entries()];
                  let idx = 0;
                  const cursorReq = {};
                  const emitNext = () => {
                    if (idx >= entries.length) {
                      cursorReq.result = null;
                      cursorReq.onsuccess?.();
                      return;
                    }
                    const [key, value] = entries[idx++];
                    cursorReq.result = { key, value, continue: () => queueMicrotask(emitNext) };
                    cursorReq.onsuccess?.();
                  };
                  queueMicrotask(emitNext);
                  return cursorReq;
                },
              });
              return tx;
            },
          };
          req.result = db;
          req.onupgradeneeded?.();
          req.onsuccess?.();
        });
      },
    },
  };
}

function fakeCutoverBrowser(overrides = {}) {
  const sent = [];
  const listeners = new Set();
  const pageState = new Map();
  let targets = 0;
  let sessions = 0;
  let navSeq = 0;
  const connection = {
    sent,
    pageState,
    async send(method, params = {}, sessionId) {
      sent.push({ method, params, sessionId });
      if (overrides.onSend) {
        const custom = await overrides.onSend({ method, params, sessionId, sent, pageState, connection });
        if (custom !== undefined) return custom;
      }
      if (method === "Target.getTargets") return { targetInfos: [] };
      if (method === "Target.createTarget") return { targetId: `t${++targets}` };
      if (method === "Browser.getWindowForTarget") return { windowId: 1 };
      if (method === "Browser.getWindowBounds") return { bounds: { windowState: "fullscreen" } };
      if (method === "Runtime.evaluate") {
        const expr = String(params.expression ?? "");
        const state = pageState.get(sessionId) ?? { fenced: false, draft: { ok: true, hookInstalled: true, dirty: false } };
        if (expr.includes("__charioxCutoverFence")) {
          const enabled = expr.includes("(true");
          state.fenced = enabled;
          pageState.set(sessionId, state);
          return { result: { value: enabled } };
        }
        if (expr.includes("__charioxCutoverProtectOutgoing")) {
          state.fenced = true;
          pageState.set(sessionId, state);
          if (typeof state.capture === "function") {
            const val = await state.capture(expr);
            return { result: { value: val } };
          }
          const draft = state.draft ?? { dirty: false };
          return { result: { value: { ok: true, hookInstalled: true, ...draft } } };
        }
        return { result: { value: true } };
      }
      if (method === "Page.navigate" || method === "Page.reload") {
        const loaderId = `doc-${sessionId}-${++navSeq}`;
        const frameId = `frame-${sessionId}`;
        if (!overrides.suppressAutoNavigated) {
          queueMicrotask(() => {
            void connection.emit({
              method: "Page.frameNavigated",
              sessionId,
              params: { frame: { id: frameId, loaderId } },
            });
          });
        }
        return { frameId, loaderId };
      }
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: `frame-${sessionId}`, loaderId: `doc-${sessionId}` } } };
      return {};
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    async emit(message) {
      for (const listener of [...listeners]) await listener(message);
    },
  };
  const browser = {
    closed: [],
    async ensureConnection() { return connection; },
    async ensureTargetSession(_connection, targetId) { return `s${++sessions}-${targetId}`; },
    async closePageTarget(_connection, targetId) { this.closed.push(targetId); },
  };
  return { browser, connection, pageState };
}

test("cutover barrier pins foreground and background Tabs past idleMs, closes admission, and holds until verified resolution", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");
  let now = 1000;
  const { browser, connection, pageState } = fakeCutoverBrowser();
  const tabs = new AppTabs(browser, {
    idleMs: 50,
    now: () => now,
    cutover: { recoveryDir },
  });

  const fg = await tabs.open({ origin_label: "univer-fg", installation_id: "univer", assets: [asset("index.html", "<p>fg</p>")] });
  const bg = await tabs.open({
    origin_label: "univer-bg",
    installation_id: "univer-bg",
    projection: { kind: "agent", agent: "agent-1" },
    assets: [asset("index.html", "<p>bg</p>")],
  });
  const fgSession = [...tabs.apps.keys()][0];
  const bgSession = [...tabs.apps.keys()][1];
  await connection.emit({ method: "Page.frameNavigated", sessionId: fgSession, params: { frame: { loaderId: "doc-fg" } } });
  await connection.emit({ method: "Page.frameNavigated", sessionId: bgSession, params: { frame: { loaderId: "doc-bg" } } });

  pageState.set(fgSession, {
    fenced: false,
    draft: { dirty: true, entityId: "sheet-fg", baseRevision: "42", payload: { cells: { A1: "fg-edit" } } },
  });
  pageState.set(bgSession, {
    fenced: false,
    draft: { dirty: true, entityId: "sheet-bg", baseRevision: "7", payload: { cells: { B2: "bg-edit" } } },
  });

  const started = await tabs.beginCutover();
  assert.equal(started.status, "holding");
  assert.equal(started.admissionClosed, true);
  assert.deepEqual(started.pinnedTargets.sort(), [fg.target_id, bg.target_id].sort());
  assert.equal(started.blockers.length, 2);

  // Advance well past idleMs: neither foreground nor background Tab may be retired while pinned.
  now += 500_000;
  await tabs.retireIdle();
  assert.equal(browser.closed.length, 0);
  assert.equal(tabs.apps.size, 2);

  // New Tab opens and ordinary mutations are rejected while cutover is active.
  await assert.rejects(
    tabs.open({ origin_label: "new-app", installation_id: "new-app", assets: [asset("index.html", "x")] }),
    /admission is closed/i,
  );
  await assert.rejects(
    tabs.agent({ target_id: fg.target_id, agent: "agent-1", call: "invoke", name: "edit_cell", input: {} }),
    /fenced read-only/i,
  );

  // Strict resolution verification: unverified saved / bogus export / unbound discard MUST fail.
  const fgItem = started.liveTabs.find((x) => x.targetId === fg.target_id);
  const bgItem = started.liveTabs.find((x) => x.targetId === bg.target_id);
  assert.ok(fgItem.copyPath && bgItem.copyPath);

  await assert.rejects(tabs.resolveCutoverItem({ itemId: fgItem.id, kind: "saved" }), /saveReceiptId/i);
  await assert.rejects(
    tabs.resolveCutoverItem({ itemId: fgItem.id, kind: "saved", saveReceiptId: "rcpt-1", sha256: fgItem.sha256 }),
    /savedRevision/i,
  );
  await assert.rejects(
    tabs.resolveCutoverItem({ itemId: bgItem.id, kind: "exported", exportPath: join(dir, "missing.json"), sha256: bgItem.sha256 }),
    /could not be read/i,
  );
  const wrongExport = join(dir, "wrong-export.json");
  await writeFile(wrongExport, JSON.stringify({ tampered: true }));
  await assert.rejects(
    tabs.resolveCutoverItem({ itemId: bgItem.id, kind: "exported", exportPath: wrongExport, sha256: bgItem.sha256 }),
    /do not match/i,
  );
  await assert.rejects(
    tabs.resolveCutoverItem({ itemId: fgItem.id, kind: "discarded", confirmedBy: "owner-1", revision: "42", sha256: fgItem.sha256 }),
    /kernel-authenticated owner/i,
  );
  await assert.rejects(
    tabs.resolveCutoverItem({ itemId: fgItem.id, kind: "discarded", _authenticatedOwner: "owner-1", confirmedBy: "owner-1", revision: "42", sha256: fgItem.sha256 }),
    /confirmedItemId/i,
  );
  // Forged save receipt (never recorded by controller/kernel) MUST be rejected.
  await assert.rejects(
    tabs.resolveCutoverItem({
      itemId: fgItem.id,
      kind: "saved",
      saveReceiptId: "forged-rcpt-43",
      savedRevision: "43",
      revision: "42",
      sha256: fgItem.sha256,
    }),
    /controller-verified backend save receipt/i,
  );

  // Exercise the REAL production App save path (Univer-style `write_file` + `save_workbook` returning `{ version: "43" }`):
  // 1. A save without attested committed bytes (even with matching base version or forged params.sha256) must NOT mint a receipt!
  await connection.emit({
    method: "Runtime.bindingCalled",
    sessionId: fgSession,
    params: {
      name: "__charioxAppCall",
      payload: JSON.stringify({
        id: "call-unattested",
        method: "save_workbook",
        params: { name: "sheet-fg.univer.json", version: "42", sha256: fgItem.sha256 },
      }),
    },
  });
  const unattestedDrained = await tabs.takeCalls();
  assert.equal(unattestedDrained.calls.length, 1);
  const unattestedResp = await tabs.respond({ target_id: fg.target_id, call_id: "call-unattested", result: { version: "43" } });
  assert.equal(unattestedResp.cutoverSaveReceipt, undefined, "save without attested committed bytes must never mint a receipt or trust params.sha256");

  // 2. Real committed `write_file` (exact captured payload) + `save_workbook` returning `{ version: "43" }`
  //    mints a controller-verified save receipt bound to the attested bytes, clearing the blocker!
  const fgSavedBytes = JSON.stringify({ cells: { A1: "fg-edit" } });
  await connection.emit({
    method: "Runtime.bindingCalled",
    sessionId: fgSession,
    params: {
      name: "__charioxAppCall",
      payload: JSON.stringify({
        id: "call-fg-write",
        method: "write_file",
        params: { name: "sheet-fg.univer.json", text: fgSavedBytes, offset: 0, final: true, offer: false },
      }),
    },
  });
  await tabs.takeCalls();
  await tabs.respond({ target_id: fg.target_id, call_id: "call-fg-write", result: { written: fgSavedBytes.length } });

  await connection.emit({
    method: "Runtime.bindingCalled",
    sessionId: fgSession,
    params: {
      name: "__charioxAppCall",
      payload: JSON.stringify({ id: "call-real-save", method: "save_workbook", params: { name: "sheet-fg.univer.json", version: "42" } }),
    },
  });
  const drained = await tabs.takeCalls();
  assert.equal(drained.calls.length, 1);
  assert.equal(drained.calls[0].method, "save_workbook");
  const saveResp = await tabs.respond({
    target_id: fg.target_id,
    call_id: "call-real-save",
    result: { version: "43" },
  });
  assert.ok(saveResp.cutoverSaveReceipt, "real Univer-style write_file + save_workbook response { version } must mint a controller-verified save receipt");
  assert.equal(saveResp.cutoverSaveReceipt.savedRevision, "43");
  assert.equal(saveResp.cutoverSaveReceipt.sha256, fgItem.sha256);
  assert.ok(
    tabs.verifyCutover().saveReceipts.some((r) => r.saveReceiptId === saveResp.cutoverSaveReceipt.saveReceiptId),
    "verifyCutover must surface controller-verified saveReceipts to the owner flow",
  );

  await tabs.resolveCutoverItem({
    itemId: fgItem.id,
    kind: "saved",
    saveReceiptId: saveResp.cutoverSaveReceipt.saveReceiptId,
    savedRevision: "43",
    revision: "42",
    sha256: fgItem.sha256,
  });
  await tabs.resolveCutoverItem({
    itemId: bgItem.id,
    kind: "exported",
    exportPath: bgItem.copyPath,
    sha256: bgItem.sha256,
  });
  assert.equal(tabs.verifyCutover().ready, true);

  // Verified resolutions persist under recoveryDir across Abort + retry Begin for the same (itemId, sha256).
  await tabs.abortCutover();
  const retried = await tabs.beginCutover();
  assert.equal(retried.status, "ready", "persisted verified resolutions must survive Abort + retry Begin");
  assert.equal(retried.blockers.length, 0);
});

test("BRIDGE_SOURCE __charioxCutoverProtectOutgoing blocks pointer/control edits, runs beforeUpdate and strict IndexedDB flush under fence, and fails closed on errors", async () => {
  const { browser, connection } = fakeCutoverBrowser();
  const tabs = new AppTabs(browser);
  await tabs.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>u</p>")] });
  const bridgeSource = connection.sent.find((m) => m.method === "Page.addScriptToEvaluateOnNewDocument").params.source;

  const makeMockDoc = (controls = []) => {
    const listeners = new Map();
    return {
      listeners,
      readyState: "complete",
      documentElement: {
        inert: false,
        attrs: new Map(),
        setAttribute(k, v) { this.attrs.set(k, v); },
        removeAttribute(k) { this.attrs.delete(k); },
      },
      addEventListener(type, fn) {
        const list = listeners.get(type) ?? [];
        list.push(fn);
        listeners.set(type, list);
      },
      removeEventListener() {},
      querySelectorAll(selector) {
        if (selector.includes("button")) return controls;
        return controls.filter((c) => ["INPUT", "TEXTAREA", "SELECT"].includes(c.tagName));
      },
    };
  };

  // Scenario A: Dirty in-memory workbook + dirty form field flushed under fence; pointer/click/change blocked.
  const storage = new Map();
  let inMemoryWorkbook = { sheet1: { A1: "unsaved-in-memory" }, baseRevision: "11" };
  let fenceActiveDuringBeforeUpdate = false;
  const mockForm = { id: "sheet-form", getAttribute: () => null };
  const inputAttrs = new Map();
  const mockInput = {
    tagName: "INPUT",
    type: "text",
    id: "title",
    name: "title",
    form: mockForm,
    disabled: false,
    readOnly: false,
    defaultValue: "",
    value: "unsaved-form-title",
    closest: () => null,
    getAttribute: (k) => inputAttrs.get(k) ?? null,
    setAttribute: (k, v) => inputAttrs.set(k, v),
    removeAttribute: (k) => inputAttrs.delete(k),
    hasAttribute: (k) => inputAttrs.has(k),
  };
  const mockButton = {
    tagName: "BUTTON",
    disabled: false,
    attrs: new Map(),
    getAttribute(k) { return this.attrs.get(k) ?? null; },
    setAttribute(k, v) { this.attrs.set(k, v); },
    removeAttribute(k) { this.attrs.delete(k); },
  };
  const doc = makeMockDoc([mockInput, mockButton]);
  const idbOk = makeFakeIndexedDb();
  const ctx = vm.createContext({
    document: doc,
    location: { pathname: "/" },
    indexedDB: idbOk.indexedDB,
    MutationObserver: class { observe() {} },
    setTimeout,
    clearTimeout,
    localStorage: {
      get length() { return storage.size; },
      key(i) { return [...storage.keys()][i] ?? null; },
      getItem(k) { return storage.get(k) ?? null; },
    },
    addEventListener() {},
    crypto: globalThis.crypto,
    __charioxAppCall() {},
  });
  vm.runInContext(bridgeSource, ctx);
  ctx.chariox.view.beforeUpdate(async () => {
    fenceActiveDuringBeforeUpdate = doc.documentElement.attrs.get("data-chariox-cutover-fenced") === "1";
    storage.set("chariox.univer.draft", JSON.stringify(inMemoryWorkbook));
  });

  assert.equal(storage.size, 0);
  const captured = await ctx.__charioxCutoverProtectOutgoing("cutover", 1000);
  assert.equal(fenceActiveDuringBeforeUpdate, true, "edit fence must already be active when beforeUpdate runs");
  assert.equal(doc.documentElement.inert, true, "documentElement.inert must be enabled under fence");
  assert.equal(mockButton.disabled, false, "fence must NOT mutate el.disabled so native FormData stays intact");
  assert.equal(mockInput.disabled, false, "fence must NOT mutate el.disabled so native FormData stays intact");
  assert.equal(mockButton.getAttribute("aria-disabled"), "true");
  assert.equal(mockInput.getAttribute("aria-disabled"), "true");
  assert.equal(captured.ok, true);
  assert.equal(captured.hookInstalled, true);
  assert.equal(captured.dirty, true);
  assert.equal(captured.storageKey, "chariox.univer.draft");
  assert.match(captured.payload.localStorage["chariox.univer.draft"], /unsaved-in-memory/);
  assert.equal(captured.payload.formDrafts["chariox.form-draft.v1:/"]['["sheet-form","INPUT","title"]'], "unsaved-form-title");

  // Pointer-driven events (click, pointerdown, change, submit) MUST be intercepted and cancelled under fence.
  for (const eventType of ["click", "pointerdown", "mousedown", "change", "submit"]) {
    const handlers = doc.listeners.get(eventType) ?? [];
    assert.ok(handlers.length > 0, `cutover fence must register capture listener for ${eventType}`);
    let prevented = false;
    let stopped = false;
    handlers[0]({ preventDefault() { prevented = true; }, stopImmediatePropagation() { stopped = true; } });
    assert.equal(prevented, true, `${eventType} must be prevented under fence`);
    assert.equal(stopped, true, `${eventType} must stopImmediatePropagation under fence`);
  }

  // Releasing the fence restores inert and aria-disabled states cleanly.
  ctx.__charioxCutoverFence(false);
  assert.equal(doc.documentElement.inert, false);
  assert.equal(mockButton.getAttribute("aria-disabled"), null);
  assert.equal(mockInput.getAttribute("aria-disabled"), null);

  // Scenario B: A throwing beforeUpdate handler MUST fail cutover capture (not report clean!).
  const failDoc = makeMockDoc([]);
  const failCtx = vm.createContext({
    document: failDoc,
    location: { pathname: "/" },
    indexedDB: makeFakeIndexedDb().indexedDB,
    MutationObserver: class { observe() {} },
    setTimeout,
    clearTimeout,
    localStorage: { length: 0, key: () => null, getItem: () => null },
    addEventListener() {},
    crypto: globalThis.crypto,
    __charioxAppCall() {},
  });
  vm.runInContext(bridgeSource, failCtx);
  failCtx.chariox.view.beforeUpdate(async () => { throw new Error("workbook serialization crashed"); });
  const failed = await failCtx.__charioxCutoverProtectOutgoing("cutover", 1000);
  assert.equal(failed.ok, false);
  assert.equal(failed.hookInstalled, true);
  assert.equal(failed.code, "before_update_failed");
  assert.match(failed.message, /workbook serialization crashed/);

  // Scenario C: IndexedDB commit failure MUST fail strict capture closed (not swallow!).
  const idbFailDoc = makeMockDoc([]);
  const idbFailCtx = vm.createContext({
    document: idbFailDoc,
    location: { pathname: "/" },
    indexedDB: makeFakeIndexedDb({ failCommit: true }).indexedDB,
    MutationObserver: class { observe() {} },
    setTimeout,
    clearTimeout,
    localStorage: { length: 0, key: () => null, getItem: () => null },
    addEventListener() {},
    crypto: globalThis.crypto,
    __charioxAppCall() {},
  });
  vm.runInContext(bridgeSource, idbFailCtx);
  const idbFailed = await idbFailCtx.__charioxCutoverProtectOutgoing("reload", 1000);
  assert.equal(idbFailed.ok, false);
  assert.equal(idbFailed.hookInstalled, true);
  assert.equal(idbFailed.code, "form_draft_commit_failed");

  // Scenario D: Ordinary input event exceeding the 16,384-char limit MUST NOT overwrite the
  // last durable form draft with an empty `{}` tombstone, and subsequent strict capture MUST
  // refuse with form_draft_overflow while preserving the prior durable draft.
  const priorKey = "chariox.form-draft.v1:/";
  const overflowIdb = makeFakeIndexedDb();
  const field1Attrs = new Map();
  const field1 = {
    tagName: "INPUT",
    type: "text",
    id: "title",
    name: "title",
    form: mockForm,
    disabled: false,
    readOnly: false,
    defaultValue: "",
    value: "durable-title",
    closest: () => null,
    getAttribute: (k) => field1Attrs.get(k) ?? null,
    setAttribute: (k, v) => field1Attrs.set(k, v),
    removeAttribute: (k) => field1Attrs.delete(k),
    hasAttribute: (k) => field1Attrs.has(k),
  };
  const field2Attrs = new Map();
  const field2 = {
    tagName: "TEXTAREA",
    id: "body",
    name: "body",
    form: mockForm,
    disabled: false,
    readOnly: false,
    defaultValue: "",
    value: "initial-body",
    closest: () => null,
    getAttribute: (k) => field2Attrs.get(k) ?? null,
    setAttribute: (k, v) => field2Attrs.set(k, v),
    removeAttribute: (k) => field2Attrs.delete(k),
    hasAttribute: (k) => field2Attrs.has(k),
  };
  const overflowDoc = makeMockDoc([field1, field2]);
  const overflowCtx = vm.createContext({
    document: overflowDoc,
    location: { pathname: "/" },
    indexedDB: overflowIdb.indexedDB,
    MutationObserver: class { observe() {} },
    setTimeout,
    clearTimeout,
    localStorage: { length: 0, key: () => null, getItem: () => null },
    addEventListener() {},
    crypto: globalThis.crypto,
    __charioxAppCall() {},
  });
  vm.runInContext(bridgeSource, overflowCtx);
  // Step 1: Dispatch real `input` event on normal fields and drain the ordinary write queue.
  const inputHandlers = overflowDoc.listeners.get("input") ?? [];
  assert.ok(inputHandlers.length >= 2, "must have cutover fence + draft input listeners");
  for (const fn of inputHandlers) fn({ target: field1 });
  await overflowCtx.__charioxAppDraftFlushed();
  const savedBeforeOverflow = { ...overflowIdb.store.get(priorKey) };
  assert.equal(savedBeforeOverflow['["sheet-form","INPUT","title"]'], "durable-title");
  assert.equal(savedBeforeOverflow['["sheet-form","TEXTAREA","body"]'], "initial-body");

  // Step 2: Paste >16,384 chars into field2, dispatch real `input` event, and drain ordinary queue.
  field2.value = "A".repeat(16_385);
  for (const fn of inputHandlers) fn({ target: field2 });
  await overflowCtx.__charioxAppDraftFlushed();
  assert.deepEqual(
    { ...overflowIdb.store.get(priorKey) },
    savedBeforeOverflow,
    "ordinary input overflow MUST keep the last durable draft instead of writing a {} tombstone",
  );

  // Step 3: Strict cutover capture must refuse with form_draft_overflow and still preserve prior draft.
  const overflowed = await overflowCtx.__charioxCutoverProtectOutgoing("cutover", 1000);
  assert.equal(overflowed.ok, false);
  assert.equal(overflowed.hookInstalled, true);
  assert.equal(overflowed.code, "form_draft_overflow");
  assert.deepEqual(
    { ...overflowIdb.store.get(priorKey) },
    savedBeforeOverflow,
    "strict capture overflow MUST preserve the last durable draft",
  );
});

test("changed-assets open() and reload() refuse navigation when recoveryDir is missing, and release fence + restore state on Page.navigate errorText or reload commit timeout", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-nav-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");

  // 1. Missing recoveryDir with dirty draft MUST abort navigation/reload (never silently copyPath: null).
  const noDirFixture = fakeCutoverBrowser();
  const tabsNoDir = new AppTabs(noDirFixture.browser, { cutover: { recoveryDir: null } });
  const openedNoDir = await tabsNoDir.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>v1</p>")] });
  const noDirSession = [...tabsNoDir.apps.keys()][0];
  noDirFixture.pageState.set(noDirSession, {
    fenced: false,
    draft: { dirty: true, entityId: "sheet-1", baseRevision: "3", payload: { A1: "dirty" } },
  });
  await assert.rejects(
    tabsNoDir.open({ origin_label: "univer", installation_id: "univer", entry: "v2.html", assets: [asset("v2.html", "<p>v2</p>")] }),
    /no durable migration-exempt recovery directory/i,
  );
  assert.equal(noDirFixture.pageState.get(noDirSession).fenced, false, "fence released after refused open");
  await assert.rejects(
    tabsNoDir.reload({ target_id: openedNoDir.target_id, assets: [asset("index.html", "<p>v2</p>")] }),
    /no durable migration-exempt recovery directory/i,
  );
  assert.equal(noDirFixture.pageState.get(noDirSession).fenced, false, "fence released after refused reload");

  // 2. Page.navigate returning errorText MUST throw, restore old assets/entry/ready, and release edit fence.
  let failNextNavigate = false;
  const errFixture = fakeCutoverBrowser({
    async onSend({ method }) {
      if (method === "Page.navigate" && failNextNavigate) {
        return { frameId: "f1", errorText: "net::ERR_ABORTED" };
      }
      return undefined;
    },
  });
  const tabsErr = new AppTabs(errFixture.browser, { cutover: { recoveryDir }, navigationCommitTimeoutMs: 40 });
  const openedErr = await tabsErr.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>v1</p>")] });
  const errSession = [...tabsErr.apps.keys()][0];
  errFixture.pageState.set(errSession, {
    fenced: false,
    draft: { dirty: true, entityId: "sheet-1", baseRevision: "5", payload: { A1: "keep" } },
  });
  failNextNavigate = true;
  await assert.rejects(
    tabsErr.open({ origin_label: "univer", installation_id: "univer", entry: "v2.html", assets: [asset("v2.html", "<p>v2</p>")] }),
    /net::ERR_ABORTED/,
  );
  const appAfterErr = tabsErr.apps.get(errSession);
  assert.equal(appAfterErr.entry, "index.html", "old entry must be restored on Page.navigate errorText");
  assert.equal(appAfterErr.ready, true, "old document remains ready on failed navigate");
  assert.equal(errFixture.pageState.get(errSession).fenced, false, "edit fence must be released on Page.navigate errorText");

  // 3. Page.frameNavigated arriving BEFORE Page.navigate reply resolves MUST complete cleanly without rollback.
  let emitEarlyNav = false;
  const earlyFixture = fakeCutoverBrowser({
    suppressAutoNavigated: true,
    async onSend({ method, sessionId, connection }) {
      if (method === "Page.navigate" && emitEarlyNav) {
        const frameId = `frame-${sessionId}`;
        const loaderId = "doc-early-v2";
        // Emit unrelated subframe and wrong-frame events first (must be ignored).
        await connection.emit({ method: "Page.frameNavigated", sessionId, params: { frame: { id: "sub-1", parentId: frameId, loaderId: "doc-sub" } } });
        // Emit the real top-level navigation commit BEFORE Page.navigate resolves!
        await connection.emit({ method: "Page.frameNavigated", sessionId, params: { frame: { id: frameId, loaderId } } });
        return { frameId, loaderId };
      }
      return undefined;
    },
  });
  const tabsEarly = new AppTabs(earlyFixture.browser, { cutover: { recoveryDir }, navigationCommitTimeoutMs: 50 });
  await tabsEarly.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>v1</p>")] });
  const earlySession = [...tabsEarly.apps.keys()][0];
  emitEarlyNav = true;
  await tabsEarly.open({ origin_label: "univer", installation_id: "univer", entry: "v2.html", assets: [asset("v2.html", "<p>v2</p>")] });
  assert.equal(tabsEarly.apps.get(earlySession).entry, "v2.html", "early Page.frameNavigated must commit v2 cleanly");
  assert.equal(tabsEarly.apps.get(earlySession).document, "doc-early-v2");
  await new Promise((r) => setTimeout(r, 70));
  assert.equal(tabsEarly.apps.get(earlySession).entry, "v2.html", "no stale rollback timer may fire after early commit");

  // 4. Page.reload acknowledged by CDP with no Page.frameNavigated before commit timeout MUST reject reload(), restore old assets, and release fence.
  const timeoutFixture = fakeCutoverBrowser({ suppressAutoNavigated: true });
  const tabsTimeout = new AppTabs(timeoutFixture.browser, { cutover: { recoveryDir }, navigationCommitTimeoutMs: 40 });
  const openedTimeout = await tabsTimeout.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>v1</p>")] });
  const timeoutSession = [...tabsTimeout.apps.keys()][0];
  await assert.rejects(
    tabsTimeout.reload({ target_id: openedTimeout.target_id, entry: "v2.html", assets: [asset("v2.html", "<p>v2</p>")] }),
    /did not commit/i,
  );
  assert.equal(tabsTimeout.apps.get(timeoutSession).entry, "index.html", "entry restored when reload fails to commit");
  assert.equal(timeoutFixture.pageState.get(timeoutSession).fenced, false, "edit fence released when reload commit times out");

  // 5. Target.detachedFromTarget arriving AFTER Page.reload is acknowledged MUST immediately reject
  //    the pending navigation commit waiter (never hang until timeout!).
  let detachOnReload = false;
  const detachFixture = fakeCutoverBrowser({
    suppressAutoNavigated: true,
    async onSend({ method, sessionId, connection }) {
      if (method === "Page.reload" && detachOnReload) {
        setTimeout(() => {
          void connection.emit({ method: "Target.detachedFromTarget", params: { sessionId } });
        }, 5);
        return {};
      }
      return undefined;
    },
  });
  const tabsDetach = new AppTabs(detachFixture.browser, { cutover: { recoveryDir }, navigationCommitTimeoutMs: 5_000 });
  const openedDetach = await tabsDetach.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>v1</p>")] });
  detachOnReload = true;
  const startedAt = Date.now();
  await assert.rejects(
    tabsDetach.reload({ target_id: openedDetach.target_id, entry: "v2.html", assets: [asset("v2.html", "<p>v2</p>")] }),
    /closed before navigation committed/i,
  );
  assert.ok(Date.now() - startedAt < 1_000, "detach after CDP acknowledgement must reject immediately instead of hanging");

  // 6. Target.detachedFromTarget arriving BEFORE Page.reload CDP reply resolves MUST NOT cause an
  //    unhandledRejection and MUST reject reload() cleanly once the reply settles.
  const unhandled = [];
  const onUnhandled = (err) => unhandled.push(err);
  process.on("unhandledRejection", onUnhandled);
  t.after(() => process.off("unhandledRejection", onUnhandled));
  let detachBeforeAck = false;
  const preAckFixture = fakeCutoverBrowser({
    suppressAutoNavigated: true,
    async onSend({ method, sessionId, connection }) {
      if (method === "Page.reload" && detachBeforeAck) {
        await connection.emit({ method: "Target.detachedFromTarget", params: { sessionId } });
        await new Promise((r) => setTimeout(r, 15));
        return {};
      }
      return undefined;
    },
  });
  const tabsPreAck = new AppTabs(preAckFixture.browser, { cutover: { recoveryDir }, navigationCommitTimeoutMs: 5_000 });
  const openedPreAck = await tabsPreAck.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>v1</p>")] });
  detachBeforeAck = true;
  await assert.rejects(
    tabsPreAck.reload({ target_id: openedPreAck.target_id, entry: "v2.html", assets: [asset("v2.html", "<p>v2</p>")] }),
    /closed before navigation committed/i,
  );
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(unhandled.length, 0, "detach before CDP acknowledgement must never trigger unhandledRejection");
});

test("readProfileDraftsFromDisk inventories real Chromium LocalStorage (.log & Snappy .ldb) and IndexedDB form drafts without opening any App view, and holds on corrupt stores", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-chrome-profile-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const profileDir = join(dir, "profile");
  const recoveryDir = join(dir, "recovery");

  // Build real Chromium LocalStorage LevelDB (`Default/Local Storage/leveldb`) with:
  // - a Snappy-compressed `.ldb` containing a Univer workbook draft on https://app.univer.invalid
  // - a `.log` WAL containing a live override + a deleted key (must NOT appear) + a non-App origin (must be ignored)
  const lsDir = join(profileDir, "Default", "Local Storage", "leveldb");
  await mkdir(lsDir, { recursive: true });
  const univerKey = Buffer.concat([Buffer.from("_https://app.univer.invalid\0"), Buffer.from([1]), Buffer.from("chariox.univer.draft")]);
  const univerVal = Buffer.concat([Buffer.from([1]), Buffer.from(JSON.stringify({ baseRevision: "19", cells: { A1: "closed-tab-edit" } }))]);
  const deletedKey = Buffer.concat([Buffer.from("_https://app.univer.invalid\0"), Buffer.from([1]), Buffer.from("deleted.key")]);
  const deletedVal = Buffer.concat([Buffer.from([1]), Buffer.from("gone")]);
  const websiteKey = Buffer.concat([Buffer.from("_https://example.com\0"), Buffer.from([1]), Buffer.from("site-key")]);
  const websiteVal = Buffer.concat([Buffer.from([1]), Buffer.from("not-an-app")]);
  await writeFile(join(lsDir, "000005.ldb"), buildLevelDbTable([
    { key: univerKey, value: univerVal, seq: 1, type: 1 },
    { key: deletedKey, value: deletedVal, seq: 2, type: 1 },
    { key: websiteKey, value: websiteVal, seq: 3, type: 1 },
  ]));
  await writeFile(join(lsDir, "000006.log"), buildLevelDbLog([
    { key: deletedKey, type: 0 }, // delete overrides sequence 2
  ], 4));

  // Replay REAL Chromium 158 IndexedDB LevelDB (`000003.log` captured directly from Google Chrome 158.0.8127.89)
  // containing Blink 0xFF 0x15 + 0xFE trailer-offset header + V8 0xFF 0x10 + 0x00 alignment padding before TwoByteString,
  // with BOTH a dirty form draft (`chariox.form-draft.v1:/`) AND a real cleared `{}` tombstone (`chariox.form-draft.v1:/cleared`).
  const draftKey = encodeChromiumIdbStringKey("chariox.form-draft.v1:/");
  assert.equal(decodeChromiumIdbStringKey(draftKey), "chariox.form-draft.v1:/");
  const dirtyVal = encodeBlinkSerializedObject({ '["form","INPUT","title"]': "buy milk", '["form","TEXTAREA","notes"]': "café 日本語" });
  assert.deepEqual(decodeBlinkSerializedValue(dirtyVal), {
    '["form","INPUT","title"]': "buy milk",
    '["form","TEXTAREA","notes"]': "café 日本語",
  });
  const emptyTombstoneVal = encodeBlinkSerializedObject({});
  assert.deepEqual(decodeBlinkSerializedValue(emptyTombstoneVal), {});

  const idbTodoDir = join(profileDir, "Default", "IndexedDB", "https_app.todo.invalid_0.indexeddb.leveldb");
  await mkdir(idbTodoDir, { recursive: true });
  await writeFile(join(idbTodoDir, "000003.log"), REAL_CHROME_158_IDB_LOG);

  const encodeUtf16Be = (s) => {
    const out = Buffer.alloc(s.length * 2);
    for (let i = 0; i < s.length; i += 1) out.writeUInt16BE(s.charCodeAt(i), i * 2);
    return out;
  };
  const builtInFormMeta = [
    { key: Buffer.from([0x00, 0x01, 0x00, 0x00, 0x01]), value: encodeUtf16Be("chariox-form-drafts") },
    { key: Buffer.from([0x00, 0x01, 0x00, 0x00, 0x32, 0x01, 0x00]), value: encodeUtf16Be("drafts") },
  ];
  const idbEmptyDir = join(profileDir, "Default", "IndexedDB", "https_app.clean.invalid_0.indexeddb.leveldb");
  await mkdir(idbEmptyDir, { recursive: true });
  await writeFile(join(idbEmptyDir, "000003.log"), buildLevelDbLog([
    ...builtInFormMeta,
    { key: draftKey, value: emptyTombstoneVal },
  ], 1));

  const found = await readProfileDraftsFromDisk(profileDir);
  assert.equal(found.length, 2, "must detect both Univer LocalStorage and real Chrome 158 Todo IndexedDB drafts while ignoring websites, deleted keys, and empty tombstones");
  const univerDraft = found.find((d) => d.origin === "https://app.univer.invalid");
  const todoDraft = found.find((d) => d.origin === "https://app.todo.invalid");
  assert.ok(univerDraft);
  assert.equal(univerDraft.baseRevision, "19");
  assert.match(univerDraft.payloadBytes.toString("utf8"), /closed-tab-edit/);
  assert.doesNotMatch(univerDraft.payloadBytes.toString("utf8"), /deleted\.key/);
  assert.ok(todoDraft);
  const todoPayload = JSON.parse(todoDraft.payloadBytes.toString("utf8"));
  assert.equal(todoPayload.records.length, 1, "cleared Chrome 158 tombstone record must be skipped while keeping the dirty draft");
  assert.equal(todoPayload.records[0].key, "chariox.form-draft.v1:/");
  assert.equal(todoPayload.records[0].fields['["form","INPUT","title"]'], "buy milk");
  assert.equal(todoPayload.records[0].fields['["form","TEXTAREA","notes"]'], "café 日本語");

  // Corrupt Blink/V8 IndexedDB value MUST fail closed (never silently skipped!).
  const corruptIdbProfile = join(dir, "corrupt-idb-profile");
  const corruptIdbDir = join(corruptIdbProfile, "Default", "IndexedDB", "https_app.todo.invalid_0.indexeddb.leveldb");
  await mkdir(corruptIdbDir, { recursive: true });
  await writeFile(join(corruptIdbDir, "000001.log"), buildLevelDbLog([
    ...builtInFormMeta,
    { key: draftKey, value: Buffer.from([0x01, 0xff, 20, 0xff, 15, 0x6f, 0x22, 0x7f]) }, // truncated string inside object
  ], 1));
  await assert.rejects(readProfileDraftsFromDisk(corruptIdbProfile), /corrupt predecessor IndexedDB value/i);

  // Feed through AppCutoverBarrier with ZERO open App Tabs: must copy durably and hold cutover.
  const { browser } = fakeCutoverBrowser();
  const tabs = new AppTabs(browser, { cutover: { profileDir, recoveryDir } });
  const started = await tabs.beginCutover();
  assert.equal(started.status, "holding");
  assert.equal(started.profileDrafts.length, 2);
  for (const draft of started.profileDrafts) {
    assert.ok(draft.copyPath);
    const copied = JSON.parse(await readFile(draft.copyPath, "utf8"));
    assert.equal(copied.sha256, draft.sha256);
    assert.equal(sha256Hex(Buffer.from(copied.payloadBase64, "base64")), draft.sha256);
  }

  // Corrupt LevelDB table magic -> cutover MUST hold with unreadable_profile!
  const corruptDir = join(dir, "corrupt-profile");
  const corruptLs = join(corruptDir, "Default", "Local Storage", "leveldb");
  await mkdir(corruptLs, { recursive: true });
  await writeFile(join(corruptLs, "000001.ldb"), Buffer.alloc(64, 0xaa));
  const { browser: bCorrupt } = fakeCutoverBrowser();
  const tabsCorrupt = new AppTabs(bCorrupt, { cutover: { profileDir: corruptDir, recoveryDir } });
  const corruptStarted = await tabsCorrupt.beginCutover();
  assert.equal(corruptStarted.status, "holding");
  assert.ok(corruptStarted.blockers.some((b) => b.kind === "unreadable_profile"));

  // Missing page capture hook (returns undefined) MUST fail closed with uncaptured_tab (never silent clean!).
  const { browser: bNoHook, pageState: psNoHook } = fakeCutoverBrowser();
  const tabsNoHook = new AppTabs(bNoHook, { cutover: { recoveryDir } });
  await tabsNoHook.open({ origin_label: "nohook", installation_id: "nohook", assets: [asset("index.html", "x")] });
  const noHookSession = [...tabsNoHook.apps.keys()][0];
  psNoHook.set(noHookSession, { fenced: false, capture: async () => undefined });
  const noHookStart = await tabsNoHook.beginCutover();
  assert.equal(noHookStart.status, "holding");
  assert.ok(noHookStart.blockers.some((b) => b.kind === "uncaptured_tab"));
  assert.match(noHookStart.liveTabs[0].captureError, /hook is absent/i);

  // Uncaptured Tab disappearance / capture failure requires kernel-authenticated owner + acknowledgeCaptureFailure + confirmedReason.
  const { browser: bUncaptured, pageState: psUncaptured } = fakeCutoverBrowser();
  const tabsUncaptured = new AppTabs(bUncaptured, { cutover: { recoveryDir } });
  await tabsUncaptured.open({ origin_label: "broken", installation_id: "broken", assets: [asset("index.html", "x")] });
  const brokenSession = [...tabsUncaptured.apps.keys()][0];
  psUncaptured.set(brokenSession, {
    fenced: false,
    capture: async () => ({ ok: false, hookInstalled: true, code: "before_update_failed", message: "serialization failed" }),
  });
  const brokenStart = await tabsUncaptured.beginCutover();
  assert.equal(brokenStart.status, "holding");
  const brokenItem = brokenStart.liveTabs[0];
  assert.ok(brokenItem.captureError);
  await assert.rejects(
    tabsUncaptured.resolveCutoverItem({ itemId: brokenItem.id, kind: "discarded", operationId: brokenStart.operationId, _authenticatedOwner: "owner-1", confirmedBy: "owner-1", confirmedItemId: brokenItem.id }),
    /acknowledgeCaptureFailure/i,
  );
  await assert.rejects(
    tabsUncaptured.resolveCutoverItem({
      itemId: brokenItem.id,
      kind: "discarded",
      _authenticatedOwner: "owner-1",
      confirmedBy: "owner-1",
      confirmedItemId: brokenItem.id,
      acknowledgeCaptureFailure: true,
      confirmedReason: "missing operationId must fail",
    }),
    /operationId/i,
  );
  await tabsUncaptured.resolveCutoverItem({
    itemId: brokenItem.id,
    kind: "discarded",
    operationId: brokenStart.operationId,
    _authenticatedOwner: "owner-1",
    confirmedBy: "owner-1",
    confirmedItemId: brokenItem.id,
    acknowledgeCaptureFailure: true,
    confirmedReason: "owner verified external copy",
  });
  assert.equal(tabsUncaptured.verifyCutover().ready, true);

  // Uncaptured discard MUST NOT persist across Abort + retry Begin: after editing reopens,
  // a subsequent capture failure on the same target MUST require fresh owner approval.
  await tabsUncaptured.abortCutover();
  const brokenRetry = await tabsUncaptured.beginCutover();
  assert.equal(brokenRetry.status, "holding", "uncaptured discard approval must never carry over after Abort");
  assert.ok(brokenRetry.blockers.some((b) => b.kind === "uncaptured_tab"));
});

test("cold KernelBrowserHost resolves root-managed Linux profile dir without launching Chromium and supports post-Abort resolve + retry Begin", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cold-host-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const root = join(dir, "kernel-browser-root");
  const linuxBase = join(dir, "var-lib-chariox-browser");
  const recoveryDir = join(dir, "recovery");

  // Root-managed Linux profile path MUST match browser-user layout (/var/lib/chariox-browser/<digest>/profile).
  const expectedLinuxProfile = resolveColdProfileDir(root, { platform: "linux", uid: 0, base: linuxBase });
  assert.ok(expectedLinuxProfile.startsWith(linuxBase));
  assert.ok(expectedLinuxProfile.endsWith("/profile"));

  // Populate a dirty closed-tab LocalStorage draft directly in the cold profile directory.
  const lsDir = join(expectedLinuxProfile, "Default", "Local Storage", "leveldb");
  await mkdir(lsDir, { recursive: true });
  const key = Buffer.concat([Buffer.from("_https://app.univer.invalid\0"), Buffer.from([1]), Buffer.from("chariox.univer.draft")]);
  const val = Buffer.concat([Buffer.from([1]), Buffer.from(JSON.stringify({ baseRevision: "88", cells: { A1: "cold-draft" } }))]);
  await writeFile(join(lsDir, "000001.log"), buildLevelDbLog([{ key, value: val }], 1));

  // Cold host with a Chromium launcher that throws if ever started!
  const host = new KernelBrowserHost(root);
  t.after(() => host.stop().catch(() => {}));
  host.chromium.resolveColdProfileDir = () => expectedLinuxProfile;
  host.start = async () => { throw new Error("cold cutover MUST NOT launch Chromium"); };

  const startedReply = await host.handle({ id: "1", method: "browser.app.cutover.begin", params: {} });
  assert.equal(startedReply.ok, true);
  const started = startedReply.result;
  assert.equal(started.status, "holding");
  assert.equal(started.profileDrafts.length, 1);
  const draft = started.profileDrafts[0];

  // Abort cutover (as Setup does when held), resolve the profile draft while cutover is NOT active, then retry Begin.
  const abortReply = await host.handle({ id: "2", method: "browser.app.cutover.abort", params: {} });
  assert.equal(abortReply.ok, true);
  const resolveReply = await host.handle({
    id: "3",
    method: "browser.app.cutover.resolve",
    params: {
      itemId: draft.id,
      kind: "discarded",
      _authenticatedOwner: "owner-root",
      confirmedBy: "owner-root",
      confirmedItemId: draft.id,
      revision: "88",
      sha256: draft.sha256,
    },
  });
  assert.equal(resolveReply.ok, true);

  const retriedReply = await host.handle({ id: "4", method: "browser.app.cutover.begin", params: {} });
  assert.equal(retriedReply.ok, true);
  assert.equal(retriedReply.result.status, "ready");
  assert.equal(retriedReply.result.blockers.length, 0);
  const verifiedReply = await host.handle({ id: "5", method: "browser.app.cutover.verify", params: {} });
  assert.equal(verifiedReply.ok, true);
  assert.equal(verifiedReply.result.ready, true);
});

test("abandoned cutover Begin expires controller admission and page fences automatically and rejects late Begin after Abort", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-lease-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");
  const { browser, pageState } = fakeCutoverBrowser();
  const tabs = new AppTabs(browser, { cutover: { recoveryDir } });

  await tabs.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>live</p>")] });
  const liveSession = [...tabs.apps.keys()][0];
  pageState.set(liveSession, {
    fenced: false,
    draft: { dirty: true, entityId: "sheet-live", baseRevision: "1", payload: { cells: { A1: "edit" } } },
  });

  // 1. Abandoned Begin with short leaseTtlMs fences live page and closes admission, then expires automatically.
  const started = await tabs.beginCutover({ operationId: "op-abandoned", leaseTtlMs: 35 });
  assert.equal(started.status, "holding");
  assert.equal(started.operationId, "op-abandoned");
  assert.equal(pageState.get(liveSession).fenced, true, "live page must be fenced during active lease");

  // Abort for a DIFFERENT operation MUST NOT release the active fence or clear active cutover!
  const wrongAbort = await tabs.abortCutover({ operationId: "op-foreign" });
  assert.equal(wrongAbort.aborted, false);
  assert.equal(wrongAbort.ignored, true);
  assert.equal(wrongAbort.reason, "operation_mismatch");
  assert.equal(pageState.get(liveSession).fenced, true, "foreign Abort must leave active page fence intact");
  assert.equal(tabs.cutover.admissionClosed, true, "foreign Abort must leave admission closed");

  await assert.rejects(
    tabs.open({ origin_label: "other", installation_id: "other", assets: [asset("index.html", "x")] }),
    /admission is closed/i,
  );

  // Wait past leaseTtlMs without calling Abort or Verify (simulating Setup disappearing).
  await new Promise((r) => setTimeout(r, 70));
  assert.equal(pageState.get(liveSession).fenced, false, "page edit fence must release automatically on lease expiry");
  assert.equal(tabs.verifyCutover({ operationId: "op-abandoned" }).ready, false);
  assert.equal(tabs.verifyCutover({ operationId: "op-abandoned" }).blockers[0].kind, "cutover_not_started");
  // New App Tab admission is open again.
  const reopened = await tabs.open({ origin_label: "other", installation_id: "other", assets: [asset("index.html", "x")] });
  assert.ok(reopened.target_id);

  // 2. Abort records operationId so a late/reordered Begin for the same operation is rejected without fencing.
  await tabs.abortCutover({ operationId: "op-late-race" });
  await assert.rejects(
    tabs.beginCutover({ operationId: "op-late-race", leaseTtlMs: 5_000 }),
    /already aborted/i,
  );
  assert.equal(pageState.get(liveSession).fenced, false, "rejected late Begin must leave page unfenced");
  assert.equal(tabs.cutover.admissionClosed, false, "rejected late Begin must leave admission open");

  // 3. Room worker RPC path (handleBrowserControllerRequest): abandoned Begin with snake_case
  //    operation_id/lease_ttl_ms expires its lease and rejects late Begin after Abort.
  const roomFixture = fakeCutoverBrowser();
  roomFixture.browser.appTabs = new AppTabs(roomFixture.browser, { cutover: { recoveryDir } });
  await roomFixture.browser.appTabs.open({
    origin_label: "room-app",
    installation_id: "room-app",
    assets: [asset("index.html", "<p>room</p>")],
  });
  const roomSession = [...roomFixture.browser.appTabs.apps.keys()][0];
  roomFixture.pageState.set(roomSession, {
    fenced: false,
    draft: { dirty: true, entityId: "room-doc", baseRevision: "2", payload: { text: "unsaved" } },
  });

  const roomBegin = await handleBrowserControllerRequest(
    { id: 1, method: "browser.app.cutover.begin", params: { operation_id: "room-op-1", lease_ttl_ms: 35 } },
    { browser: roomFixture.browser },
  );
  assert.equal(roomBegin.ok, true);
  assert.equal(roomBegin.result.status, "holding");
  assert.equal(roomFixture.pageState.get(roomSession).fenced, true);

  await new Promise((r) => setTimeout(r, 70));
  assert.equal(roomFixture.pageState.get(roomSession).fenced, false, "Room worker page fence must release on lease expiry");
  const roomVerifyExpired = await handleBrowserControllerRequest(
    { id: 2, method: "browser.app.cutover.verify", params: { operation_id: "room-op-1", lease_ttl_ms: 35 } },
    { browser: roomFixture.browser },
  );
  assert.equal(roomVerifyExpired.ok, true);
  assert.equal(roomVerifyExpired.result.ready, false);
  assert.equal(roomVerifyExpired.result.blockers[0].kind, "cutover_not_started");

  const roomAbort = await handleBrowserControllerRequest(
    { id: 3, method: "browser.app.cutover.abort", params: { operation_id: "room-op-late" } },
    { browser: roomFixture.browser },
  );
  assert.equal(roomAbort.ok, true);
  const roomLateBegin = await handleBrowserControllerRequest(
    { id: 4, method: "browser.app.cutover.begin", params: { operation_id: "room-op-late", lease_ttl_ms: 5_000 } },
    { browser: roomFixture.browser },
  );
  assert.equal(roomLateBegin.ok, false);
  assert.equal(roomLateBegin.error.code, "app_cutover_aborted");
  assert.equal(roomFixture.pageState.get(roomSession).fenced, false);
});

test("shipped Univer save path binds receipts to exact committed bytes and distinguishes two snapshots sharing a base revision", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-univer-save-proof-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");
  const { browser, connection, pageState } = fakeCutoverBrowser();
  const tabs = new AppTabs(browser, { cutover: { recoveryDir } });

  const opened = await tabs.open({
    origin_label: "univer-proof",
    installation_id: "univer",
    assets: [asset("index.html", "<p>univer v1</p>")],
  });
  const sessionId = [...tabs.apps.keys()][0];
  await connection.emit({ method: "Page.frameNavigated", sessionId, params: { frame: { loaderId: "doc-1" } } });

  // Shipped Univer LocalStorage draft shape: { localStorage: { "chariox.univer.draft.v1": "{\"base\":2,\"workbook\":...}" }, formDrafts: {} }
  const workbookOld = {
    id: "workbook",
    name: "Workbook",
    sheetOrder: ["sheet1"],
    sheets: { sheet1: { id: "sheet1", name: "Sheet1", cellData: { 0: { 0: { v: "OLD_SNAPSHOT_CELL" } } } } },
  };
  const workbookNew = {
    id: "workbook",
    name: "Workbook",
    sheetOrder: ["sheet1"],
    sheets: { sheet1: { id: "sheet1", name: "Sheet1", cellData: { 0: { 0: { v: "NEW_SNAPSHOT_CELL" } } } } },
  };

  // 1. Outgoing reload captures OLD snapshot at base: 2.
  pageState.set(sessionId, {
    fenced: false,
    draft: {
      dirty: true,
      entityId: "univer-tab",
      payload: {
        localStorage: {
          "chariox.univer.draft.v1": JSON.stringify({ base: 2, workbook: workbookOld }),
        },
        formDrafts: {},
      },
    },
  });
  await tabs.reload({ target_id: opened.target_id, assets: [asset("index.html", "<p>univer v2</p>")] });
  assert.equal(tabs.cutover.outgoingCopies.size, 1);
  const outgoingOld = [...tabs.cutover.outgoingCopies.values()][0];
  assert.equal(outgoingOld.baseRevision, "2", "extractRevisionFromPayload must read Univer's base inside localStorage JSON string");

  // 2. Reloaded page has a DIFFERENT workbook snapshot (NEW) ALSO at base: 2.
  pageState.set(sessionId, {
    fenced: false,
    draft: {
      dirty: true,
      entityId: "univer-tab",
      payload: {
        localStorage: {
          "chariox.univer.draft.v1": JSON.stringify({ base: 2, workbook: workbookNew }),
        },
        formDrafts: {},
      },
    },
  });

  // Helper: execute the exact shipped Univer chunked write_file + save_workbook sequence.
  async function runShippedUniverSave(workbook, baseVersion, newVersion, prefix) {
    const fileText = JSON.stringify({ format: "chariox-univer-workbook", version: 1, workbook });
    const mid = Math.floor(fileText.length / 2);
    const part1 = fileText.slice(0, mid);
    const part2 = fileText.slice(mid);
    const part1Bytes = Buffer.byteLength(part1, "utf8");
    await connection.emit({
      method: "Runtime.bindingCalled",
      sessionId,
      params: {
        name: "__charioxAppCall",
        payload: JSON.stringify({
          id: `${prefix}-w1`,
          method: "write_file",
          params: { name: "workbook.univer.json", text: part1, offset: 0, final: false, offer: false },
        }),
      },
    });
    await tabs.takeCalls();
    await tabs.respond({ target_id: opened.target_id, call_id: `${prefix}-w1`, result: { written: part1Bytes } });

    await connection.emit({
      method: "Runtime.bindingCalled",
      sessionId,
      params: {
        name: "__charioxAppCall",
        payload: JSON.stringify({
          id: `${prefix}-w2`,
          method: "write_file",
          params: { name: "workbook.univer.json", text: part2, offset: part1Bytes, final: true, offer: false },
        }),
      },
    });
    await tabs.takeCalls();
    await tabs.respond({ target_id: opened.target_id, call_id: `${prefix}-w2`, result: { written: Buffer.byteLength(fileText, "utf8") } });

    await connection.emit({
      method: "Runtime.bindingCalled",
      sessionId,
      params: {
        name: "__charioxAppCall",
        payload: JSON.stringify({
          id: `${prefix}-save`,
          method: "save_workbook",
          params: { name: "workbook.univer.json", version: baseVersion },
        }),
      },
    });
    await tabs.takeCalls();
    return tabs.respond({ target_id: opened.target_id, call_id: `${prefix}-save`, result: { version: newVersion } });
  }

  // Begin cutover: both liveTab (NEW, base 2) and outgoingOld (OLD, base 2) block.
  const begun = await tabs.beginCutover({ operationId: "op-univer-proof" });
  assert.equal(begun.status, "holding");
  const liveNew = begun.liveTabs[0];
  assert.equal(liveNew.baseRevision, "2");
  assert.notEqual(liveNew.sha256, outgoingOld.sha256);

  // 3. Save NEW snapshot at base 2 -> version 3: receipt MUST match liveNew ONLY, NEVER outgoingOld!
  const saveNewResp = await runShippedUniverSave(workbookNew, 2, 3, "new");
  assert.ok(saveNewResp.cutoverSaveReceipt);
  assert.equal(saveNewResp.cutoverSaveReceipt.savedRevision, "3");
  assert.ok(saveNewResp.cutoverSaveReceipt.matchedItems.some((m) => m.itemId === liveNew.id));
  assert.ok(!saveNewResp.cutoverSaveReceipt.matchedItems.some((m) => m.itemId === outgoingOld.id));

  // Attempting to resolve outgoingOld using NEW's save receipt MUST FAIL even though both share base: 2!
  await assert.rejects(
    tabs.resolveCutoverItem({
      itemId: outgoingOld.id,
      kind: "saved",
      saveReceiptId: saveNewResp.cutoverSaveReceipt.saveReceiptId,
      savedRevision: "3",
      revision: "2",
      sha256: outgoingOld.sha256,
    }),
    /controller-verified backend save receipt/i,
  );

  // Resolving liveNew with NEW's save receipt SUCCEEDS!
  await tabs.resolveCutoverItem({
    itemId: liveNew.id,
    kind: "saved",
    saveReceiptId: saveNewResp.cutoverSaveReceipt.saveReceiptId,
    savedRevision: "3",
    revision: "2",
    sha256: liveNew.sha256,
  });
  assert.equal(tabs.verifyCutover({ operationId: "op-univer-proof" }).ready, false, "outgoingOld must still block cutover");

  // 4. Committing OLD snapshot's actual bytes via shipped Univer save path mints a receipt for
  //    outgoingOld AND supersedes liveNew's earlier rev-3 save in Univer's single backend slot;
  //    exporting liveNew then resolves both cleanly.
  const saveOldResp = await runShippedUniverSave(workbookOld, 2, 4, "old");
  assert.ok(saveOldResp.cutoverSaveReceipt);
  assert.ok(saveOldResp.cutoverSaveReceipt.matchedItems.some((m) => m.itemId === outgoingOld.id));
  await tabs.resolveCutoverItem({
    itemId: outgoingOld.id,
    kind: "saved",
    saveReceiptId: saveOldResp.cutoverSaveReceipt.saveReceiptId,
    savedRevision: "4",
    revision: "2",
    sha256: outgoingOld.sha256,
  });
  const afterSupersede = tabs.verifyCutover({ operationId: "op-univer-proof" });
  assert.equal(afterSupersede.ready, false, "saving OLD at rev 4 superseded NEW at rev 3 in Univer's single slot");
  assert.ok(afterSupersede.blockers.some((b) => b.itemId === liveNew.id));
  const liveNewExportPath = join(dir, "live-new-export.json");
  await writeFile(liveNewExportPath, await readFile(liveNew.copyPath));
  await tabs.resolveCutoverItem({
    itemId: liveNew.id,
    kind: "exported",
    sha256: liveNew.sha256,
    exportPath: liveNewExportPath,
  });
  const finalVerify = tabs.verifyCutover({ operationId: "op-univer-proof" });
  assert.equal(finalVerify.ready, true);
  assert.ok(finalVerify.saveReceipts.some((r) => r.saveReceiptId === saveOldResp.cutoverSaveReceipt.saveReceiptId));
});

test("outgoing recovery copies reload after controller restart, failed resolution read unwinds admission without Abort, and write_file staging excludes exports and bounds per-tab memory", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-r6-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");

  // 1. Replacement writes outgoing-*.json, then controller restarts (empty in-memory outgoingCopies)
  //    and replacement Univer tab consumed its LocalStorage draft (live tab clean): fresh Begin MUST
  //    reload the unresolved outgoing-*.json from recoveryDir and hold cutover until resolved!
  const { browser: b1, connection: c1, pageState: ps1 } = fakeCutoverBrowser();
  const tabs1 = new AppTabs(b1, { cutover: { recoveryDir } });
  const opened1 = await tabs1.open({
    origin_label: "univer-restart",
    installation_id: "univer",
    assets: [asset("index.html", "<p>v1</p>")],
  });
  const sess1 = [...tabs1.apps.keys()][0];
  await c1.emit({ method: "Page.frameNavigated", sessionId: sess1, params: { frame: { loaderId: "doc-1" } } });
  const wb = { id: "wb", name: "Workbook", sheetOrder: ["s1"], sheets: { s1: { id: "s1", name: "S1", cellData: { 0: { 0: { v: "LOST_AFTER_RESTART" } } } } } };
  ps1.set(sess1, {
    fenced: false,
    draft: {
      dirty: true,
      entityId: "univer-restart",
      payload: { localStorage: { "chariox.univer.draft.v1": JSON.stringify({ base: 5, workbook: wb }) }, formDrafts: {} },
    },
  });
  await tabs1.reload({ target_id: opened1.target_id, assets: [asset("index.html", "<p>v2</p>")] });
  const originalCopy = [...tabs1.cutover.outgoingCopies.values()][0];
  assert.ok(originalCopy?.copyPath);

  // Simulate controller restart: brand-new AppTabs pointing at the same recoveryDir with ZERO open dirty tabs.
  const { browser: b2 } = fakeCutoverBrowser();
  const tabs2 = new AppTabs(b2, { cutover: { recoveryDir } });
  assert.equal(tabs2.cutover.outgoingCopies.size, 0);
  const afterRestartBegin = await tabs2.beginCutover({ operationId: "op-after-restart" });
  assert.equal(afterRestartBegin.status, "holding", "fresh Begin after controller restart must reload unresolved outgoing recovery file");
  assert.equal(afterRestartBegin.outgoingCopies.length, 1);
  assert.equal(afterRestartBegin.outgoingCopies[0].id, originalCopy.id);
  assert.equal(afterRestartBegin.outgoingCopies[0].sha256, originalCopy.sha256);
  assert.equal(afterRestartBegin.outgoingCopies[0].baseRevision, "5");
  assert.ok(afterRestartBegin.blockers.some((b) => b.kind === "outgoing_draft" && b.itemId === originalCopy.id));

  // Resolving via export persists into verified-resolutions.json, so a subsequent restart reports ready!
  await tabs2.resolveCutoverItem({
    itemId: originalCopy.id,
    kind: "exported",
    exportPath: originalCopy.copyPath,
    sha256: originalCopy.sha256,
  });
  assert.equal(tabs2.verifyCutover({ operationId: "op-after-restart" }).ready, true);
  const { browser: b3 } = fakeCutoverBrowser();
  const tabs3 = new AppTabs(b3, { cutover: { recoveryDir } });
  const afterResolvedRestart = await tabs3.beginCutover({ operationId: "op-after-resolved" });
  assert.equal(afterResolvedRestart.status, "ready", "resolved outgoing recovery file must stay resolved across restart");
  assert.equal(afterResolvedRestart.outgoingCopies.length, 0);

  // 2. Failed resolution-file read in Begin with NO Abort must immediately unwind admissionClosed and active lease.
  const badRecoveryDir = join(dir, "bad-recovery");
  await mkdir(badRecoveryDir, { recursive: true });
  await writeFile(join(badRecoveryDir, "verified-resolutions.json"), "{corrupt-json", "utf8");
  const { browser: bBad } = fakeCutoverBrowser();
  const tabsBad = new AppTabs(bBad, { cutover: { recoveryDir: badRecoveryDir } });
  await assert.rejects(tabsBad.beginCutover({ operationId: "op-corrupt-res", leaseTtlMs: 5_000 }));
  assert.equal(tabsBad.cutover.admissionClosed, false, "failed resolution-file read must unwind admissionClosed without Abort");
  assert.equal(tabsBad.cutover.active, null);
  const reopened = await tabsBad.open({ origin_label: "post-err", installation_id: "post-err", assets: [asset("index.html", "ok")] });
  assert.ok(reopened.target_id, "new App Tab admission must remain usable after failed Begin without Abort");

  // 3. write_file staging excludes export-only writes (offer: true and .csv) and bounds total staged bytes across filenames.
  const { browser: bMem, connection: cMem } = fakeCutoverBrowser();
  const tabsMem = new AppTabs(bMem, { cutover: { recoveryDir } });
  const memOpen = await tabsMem.open({ origin_label: "mem-cap", installation_id: "univer", assets: [asset("index.html", "<p>m</p>")] });
  const memSession = [...tabsMem.apps.keys()][0];
  await cMem.emit({ method: "Page.frameNavigated", sessionId: memSession, params: { frame: { loaderId: "doc-mem" } } });
  const memApp = tabsMem.apps.get(memSession);

  // Export-only writes (offer: true and .csv) must NOT enter stagedFileWrites.
  for (const [id, params] of [
    ["exp-offer", { name: "export.univer.json", text: "x".repeat(4096), offset: 0, final: true, offer: true }],
    ["exp-csv", { name: "sheet.csv", text: "a,b\n1,2\n", offset: 0, final: true, offer: false }],
  ]) {
    await cMem.emit({
      method: "Runtime.bindingCalled",
      sessionId: memSession,
      params: { name: "__charioxAppCall", payload: JSON.stringify({ id, method: "write_file", params }) },
    });
    await tabsMem.takeCalls();
    await tabsMem.respond({ target_id: memOpen.target_id, call_id: id, result: { written: params.text.length } });
  }
  assert.equal(memApp.stagedFileWrites?.size ?? 0, 0, "export-only writes must not retain staged buffers");

  // Multiple distinct 400 KiB .univer.json writes must stay bounded at <= 4 entries and <= 2 MiB total.
  const payload400k = "a".repeat(400 * 1024);
  for (let i = 0; i < 6; i++) {
    const id = `big-${i}`;
    await cMem.emit({
      method: "Runtime.bindingCalled",
      sessionId: memSession,
      params: {
        name: "__charioxAppCall",
        payload: JSON.stringify({
          id,
          method: "write_file",
          params: { name: `wb-${i}.univer.json`, text: payload400k, offset: 0, final: true, offer: false },
        }),
      },
    });
    await tabsMem.takeCalls();
    await tabsMem.respond({ target_id: memOpen.target_id, call_id: id, result: { written: payload400k.length } });
  }
  assert.ok((memApp.stagedFileWrites?.size ?? 0) <= 4, "stagedFileWrites must cap entries per tab");
  let totalStaged = 0;
  for (const entry of memApp.stagedFileWrites.values()) totalStaged += entry.totalBytes;
  assert.ok(totalStaged <= 2 * 1024 * 1024, `total staged bytes per tab must stay <= 2 MiB (got ${totalStaged})`);
});

test("expired lease cleanup with delayed unfence on Tab 1 cannot unfreeze a replacement Begin on Tab 2", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-unfence-race-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");

  const { browser, connection, pageState } = fakeCutoverBrowser();
  const tabs = new AppTabs(browser, { cutover: { recoveryDir } });
  await tabs.open({ origin_label: "race-1", installation_id: "race-1", assets: [asset("index.html", "<p>1</p>")] });
  await tabs.open({ origin_label: "race-2", installation_id: "race-2", assets: [asset("index.html", "<p>2</p>")] });
  const [sess1, sess2] = [...tabs.apps.keys()];
  pageState.set(sess1, { fenced: false, draft: { dirty: false } });
  pageState.set(sess2, { fenced: false, draft: { dirty: false } });

  // Intercept Runtime.evaluate on sess1 to delay expired-lease unfence so a replacement Begin overlaps it.
  let releaseDelayedUnfence;
  let delayedUnfenceStarted;
  const unfenceStartedPromise = new Promise((resolve) => { delayedUnfenceStarted = resolve; });
  const rawSend = connection.send.bind(connection);
  connection.send = async (method, params, sessionId, options) => {
    if (method === "Runtime.evaluate"
      && sessionId === sess1
      && typeof params?.expression === "string"
      && params.expression.includes("__charioxCutoverFence")
      && params.expression.includes("lease_expired")) {
      delayedUnfenceStarted();
      await new Promise((resolve) => { releaseDelayedUnfence = resolve; });
    }
    return rawSend(method, params, sessionId, options);
  };

  // 1. Start op-1 with a short TTL so expiry triggers and stalls on Tab 1's unfence.
  await tabs.beginCutover({ operationId: "op-expire-1", leaseTtlMs: 20 });
  assert.equal(pageState.get(sess1).fenced, true);
  assert.equal(pageState.get(sess2).fenced, true);

  await unfenceStartedPromise;
  // 2. While op-1's expiry cleanup is paused on Tab 1, immediately start replacement Begin op-2!
  const replacementPromise = tabs.beginCutover({ operationId: "op-replace-2", leaseTtlMs: 5_000 });
  await new Promise((r) => setTimeout(r, 15));
  // Release Tab 1's delayed unfence from op-1; op-1's cleanup must NOT proceed to unfence Tab 2!
  releaseDelayedUnfence();
  const replacement = await replacementPromise;
  assert.equal(replacement.status, "ready");
  assert.equal(replacement.admissionClosed, true);
  assert.equal(pageState.get(sess1).fenced, true, "Tab 1 must remain fenced under replacement op-2");
  assert.equal(pageState.get(sess2).fenced, true, "Tab 2 must NEVER be unfenced by expired op-1 cleanup");
});

test("same-target reload invalidates clean cutover capture, delayed export resolution cannot clear a replacement capture, and ordinary Univer Save reconciles live + disk drafts on retry", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-r8-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");

  // 1. Same-target reload of a clean fenced tab followed by a fresh edit MUST block verify with tab_navigated!
  const { browser: bNav, connection: cNav, pageState: psNav } = fakeCutoverBrowser();
  const tabsNav = new AppTabs(bNav, { cutover: { recoveryDir } });
  const navOpen = await tabsNav.open({ origin_label: "clean-app", installation_id: "clean-app", assets: [asset("index.html", "<p>v1</p>")] });
  const navSession = [...tabsNav.apps.keys()][0];
  await cNav.emit({ method: "Page.frameNavigated", sessionId: navSession, params: { frame: { loaderId: "doc-1" } } });
  psNav.set(navSession, { fenced: false, draft: { dirty: false } });

  const cleanBegin = await tabsNav.beginCutover({ operationId: "op-clean" });
  assert.equal(cleanBegin.status, "ready");
  assert.equal(tabsNav.verifyCutover({ operationId: "op-clean" }).ready, true);

  // Page/browser reloads the same target to a new document ("doc-2") with an unfenced bridge and a fresh edit!
  await cNav.emit({ method: "Page.frameNavigated", sessionId: navSession, params: { frame: { loaderId: "doc-2" } } });
  psNav.set(navSession, {
    fenced: false,
    draft: { dirty: true, entityId: "clean-app", baseRevision: "1", payload: { text: "fresh-edit-after-reload" } },
  });
  const afterReloadVerify = tabsNav.verifyCutover({ operationId: "op-clean" });
  assert.equal(afterReloadVerify.ready, false, "verify must refuse stale clean inventory after same-target reload");
  assert.ok(afterReloadVerify.blockers.some((b) => b.kind === "tab_navigated" && b.targetId === navOpen.target_id));

  // Restarting Begin after Abort captures the fresh edit on doc-2 and holds cutover!
  await tabsNav.abortCutover({ operationId: "op-clean" });
  const freshBegin = await tabsNav.beginCutover({ operationId: "op-recapture" });
  assert.equal(freshBegin.status, "holding");
  assert.ok(freshBegin.blockers.some((b) => b.kind === "dirty_tab"));

  // 2. Delayed export read crossing lease expiry and a new capture of the SAME target cannot approve the new capture!
  const { browser: bExp, connection: cExp, pageState: psExp } = fakeCutoverBrowser();
  const tabsExp = new AppTabs(bExp, { cutover: { recoveryDir } });
  const expOpen = await tabsExp.open({ origin_label: "exp-race", installation_id: "exp-race", assets: [asset("index.html", "<p>e</p>")] });
  const expSession = [...tabsExp.apps.keys()][0];
  await cExp.emit({ method: "Page.frameNavigated", sessionId: expSession, params: { frame: { loaderId: "doc-exp-1" } } });
  psExp.set(expSession, {
    fenced: false,
    draft: { dirty: true, entityId: "doc-1", baseRevision: "1", payload: { text: "OLD_DRAFT_V1" } },
  });
  const expBegin1 = await tabsExp.beginCutover({ operationId: "op-exp-1", leaseTtlMs: 25 });
  const oldItem = expBegin1.liveTabs[0];

  let releaseExportRead;
  const exportReadStarted = new Promise((resolve) => {
    tabsExp.pendingExportResolve = tabsExp.resolveCutoverItem({
      itemId: oldItem.id,
      kind: "exported",
      exportPath: oldItem.copyPath,
      sha256: oldItem.sha256,
      readExportFile: async (path) => {
        resolve();
        await new Promise((r) => { releaseExportRead = r; });
        return readFile(path);
      },
    });
  });
  await exportReadStarted;
  // Wait for op-exp-1 lease to expire, owner edits to NEW_DRAFT_V2, and op-exp-2 captures the new bytes under same tab:<targetId>!
  await new Promise((r) => setTimeout(r, 45));
  psExp.set(expSession, {
    fenced: false,
    draft: { dirty: true, entityId: "doc-1", baseRevision: "1", payload: { text: "NEW_DRAFT_V2" } },
  });
  const expBegin2 = await tabsExp.beginCutover({ operationId: "op-exp-2", leaseTtlMs: 5_000 });
  const newItem = expBegin2.liveTabs[0];
  assert.equal(newItem.id, oldItem.id);
  assert.notEqual(newItem.sha256, oldItem.sha256);

  // Now let the delayed export read for OLD_DRAFT_V1 finish: it MUST NOT resolve NEW_DRAFT_V2 in op-exp-2!
  releaseExportRead();
  await tabsExp.pendingExportResolve;
  const verifyOp2 = tabsExp.verifyCutover({ operationId: "op-exp-2" });
  assert.equal(verifyOp2.ready, false, "delayed export approval from expired op-1 must NEVER clear new capture in op-2");
  assert.ok(verifyOp2.blockers.some((b) => b.kind === "dirty_tab" && b.sha256 === newItem.sha256));

  // 3. Normal Univer Save flow: Begin -> held Setup -> Abort -> ordinary Univer write_file + save_workbook
  //    (leaving LocalStorage key in place on both live page and Chromium profile disk) -> retry Begin succeeds!
  const profileDir = join(dir, "univer-profile");
  const lsDir = join(profileDir, "Default", "Local Storage", "leveldb");
  await mkdir(lsDir, { recursive: true });
  const wb1 = {
    id: "workbook",
    name: "Workbook",
    sheetOrder: ["sheet1"],
    sheets: { sheet1: { id: "sheet1", name: "Sheet1", cellData: { 0: { 0: { v: "SAVED_BY_OWNER" } } } } },
  };
  const draftJson = JSON.stringify({ base: 2, workbook: wb1 });
  const lsKey = Buffer.concat([Buffer.from("_https://app.univer-flow.invalid\0"), Buffer.from([1]), Buffer.from("chariox.univer.draft.v1")]);
  const lsVal = Buffer.concat([Buffer.from([1]), Buffer.from(draftJson)]);
  await writeFile(join(lsDir, "000001.log"), buildLevelDbLog([{ key: lsKey, value: lsVal }], 1));

  const { browser: bU, connection: cU, pageState: psU } = fakeCutoverBrowser();
  const tabsU = new AppTabs(bU, { cutover: { profileDir, recoveryDir } });
  const uOpen = await tabsU.open({ origin_label: "univer-flow", installation_id: "univer-flow", assets: [asset("index.html", "<p>u</p>")] });
  const uSession = [...tabsU.apps.keys()][0];
  await cU.emit({ method: "Page.frameNavigated", sessionId: uSession, params: { frame: { loaderId: "doc-u1" } } });
  psU.set(uSession, {
    fenced: false,
    draft: {
      dirty: true,
      entityId: "univer-flow",
      payload: { localStorage: { "chariox.univer.draft.v1": draftJson }, formDrafts: {} },
    },
  });

  // Held Begin reports BOTH liveTab and profileDraft.
  const uBegin1 = await tabsU.beginCutover({ operationId: "op-u1" });
  assert.equal(uBegin1.status, "holding");
  assert.ok(uBegin1.blockers.some((b) => b.kind === "dirty_tab"));
  assert.ok(uBegin1.blockers.some((b) => b.kind === "profile_draft"));

  // Setup aborts so owner can run ordinary Univer Save through the shipped bridge.
  await tabsU.abortCutover({ operationId: "op-u1" });
  const wbFile = JSON.stringify({ format: "chariox-univer-workbook", version: 1, workbook: wb1 });
  await cU.emit({
    method: "Runtime.bindingCalled",
    sessionId: uSession,
    params: {
      name: "__charioxAppCall",
      payload: JSON.stringify({
        id: "u-write-1",
        method: "write_file",
        params: { name: "workbook.univer.json", text: wbFile, offset: 0, final: true, offer: false },
      }),
    },
  });
  await tabsU.takeCalls();
  await tabsU.respond({ target_id: uOpen.target_id, call_id: "u-write-1", result: { written: wbFile.length } });
  await cU.emit({
    method: "Runtime.bindingCalled",
    sessionId: uSession,
    params: {
      name: "__charioxAppCall",
      payload: JSON.stringify({
        id: "u-save-1",
        method: "save_workbook",
        params: { name: "workbook.univer.json", version: 2 },
      }),
    },
  });
  await tabsU.takeCalls();
  const uSaveResp = await tabsU.respond({ target_id: uOpen.target_id, call_id: "u-save-1", result: { version: 3 } });
  assert.ok(uSaveResp.cutoverSaveReceipt);

  // Even though Univer left localStorage['chariox.univer.draft.v1'] intact on both live page and disk,
  // retrying Begin + Verify reconciles BOTH liveTab and profileDraft against the verified save receipt!
  const uBegin2 = await tabsU.beginCutover({ operationId: "op-u2" });
  assert.equal(uBegin2.status, "ready", "ordinary Univer Save must reconcile residual live + disk drafts on retry Begin");
  assert.equal(uBegin2.blockers.length, 0);
  assert.equal(tabsU.verifyCutover({ operationId: "op-u2" }).ready, true);

  // Making a NEW edit W2 after saving W1 must hold cutover again (W1's receipt cannot clear W2)!
  await tabsU.abortCutover({ operationId: "op-u2" });
  const wb2 = { ...wb1, sheets: { sheet1: { id: "sheet1", name: "Sheet1", cellData: { 0: { 0: { v: "UNSAVED_FOLLOWUP" } } } } } };
  psU.set(uSession, {
    fenced: false,
    draft: {
      dirty: true,
      entityId: "univer-flow",
      payload: { localStorage: { "chariox.univer.draft.v1": JSON.stringify({ base: 3, workbook: wb2 }) }, formDrafts: {} },
    },
  });
  const uBegin3 = await tabsU.beginCutover({ operationId: "op-u3" });
  assert.equal(uBegin3.status, "holding", "new edit after Save must hold cutover again");
  assert.ok(uBegin3.blockers.some((b) => b.kind === "dirty_tab"));
});

test("cutover binds capture to pre-capture loaderId during pending recovery write, rejects stale A->B->unsaved A save receipts, and keeps ordinary App preferences out of dirty drafts", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-r9-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");

  // 1. Reload while persistRecoveryCopy is pending during Begin (even when old draft was already resolved):
  //    Begin MUST bind the captured draft to the pre-capture documentId and Verify MUST block with tab_navigated!
  const { browser: bNav, connection: cNav, pageState: psNav } = fakeCutoverBrowser();
  const tabsNav = new AppTabs(bNav, { cutover: { recoveryDir } });
  const navOpen = await tabsNav.open({ origin_label: "nav-write", installation_id: "nav-write", assets: [asset("index.html", "<p>v1</p>")] });
  const navSession = [...tabsNav.apps.keys()][0];
  await cNav.emit({ method: "Page.frameNavigated", sessionId: navSession, params: { frame: { loaderId: "doc-old-1" } } });
  const oldDraftPayload = { cells: { A1: "already-resolved-old-draft" } };
  psNav.set(navSession, {
    fenced: false,
    draft: { dirty: true, entityId: "sheet-1", baseRevision: "4", payload: oldDraftPayload },
  });
  // Pre-resolve the old draft via verified export so a naive post-write documentId read would mark Verify ready!
  const preBegin = await tabsNav.beginCutover({ operationId: "op-pre" });
  const preItem = preBegin.liveTabs[0];
  const exportFile = join(dir, "resolved-old.json");
  await writeFile(exportFile, JSON.stringify(oldDraftPayload));
  await tabsNav.resolveCutoverItem({ itemId: preItem.id, kind: "exported", sha256: preItem.sha256, exportPath: exportFile });
  await tabsNav.abortCutover({ operationId: "op-pre" });

  // Intercept persistRecoveryCopy during the next Begin and simulate a same-target reload mid-write!
  const origPersist = tabsNav.cutover.persistRecoveryCopy.bind(tabsNav.cutover);
  let injectedReload = false;
  tabsNav.cutover.persistRecoveryCopy = async (...args) => {
    const result = await origPersist(...args);
    if (!injectedReload) {
      injectedReload = true;
      await cNav.emit({ method: "Page.frameNavigated", sessionId: navSession, params: { frame: { loaderId: "doc-replacement-2" } } });
    }
    return result;
  };
  const duringNavBegin = await tabsNav.beginCutover({ operationId: "op-mid-write-reload" });
  assert.equal(injectedReload, true);
  assert.equal(duringNavBegin.status, "holding", "reload during Begin recovery write MUST hold even if old draft was already resolved");
  assert.ok(
    duringNavBegin.blockers.some((b) => b.kind === "tab_navigated" && b.previousDocumentId === "doc-old-1" && b.currentDocumentId === "doc-replacement-2"),
    "blocker must bind capture to pre-capture loaderId doc-old-1 against replacement doc-replacement-2",
  );
  const duringNavVerify = tabsNav.verifyCutover({ operationId: "op-mid-write-reload" });
  assert.equal(duringNavVerify.ready, false);
  assert.ok(duringNavVerify.blockers.some((b) => b.kind === "tab_navigated"));

  // 2. A -> save(rev 1) -> B -> save(rev 2) -> edit back to unsaved A (base: 2):
  //    Automatic reconciliation AND manual resolveItem({ kind: "saved" }) MUST reject stale receipt A!
  const { browser: bSeq, connection: cSeq, pageState: psSeq } = fakeCutoverBrowser();
  const tabsSeq = new AppTabs(bSeq, { cutover: { recoveryDir } });
  const seqOpen = await tabsSeq.open({ origin_label: "univer-seq", installation_id: "univer-seq", assets: [asset("index.html", "<p>u</p>")] });
  const seqSession = [...tabsSeq.apps.keys()][0];
  await cSeq.emit({ method: "Page.frameNavigated", sessionId: seqSession, params: { frame: { loaderId: "doc-seq-1" } } });
  const wbA = { id: "workbook", name: "Workbook", sheetOrder: ["sheet1"], sheets: { sheet1: { id: "sheet1", name: "Sheet1", cellData: { 0: { 0: { v: "STATE_A" } } } } } };
  const wbB = { id: "workbook", name: "Workbook", sheetOrder: ["sheet1"], sheets: { sheet1: { id: "sheet1", name: "Sheet1", cellData: { 0: { 0: { v: "STATE_B" } } } } } };
  const saveWorkbook = async (callSuffix, wb, prevVersion, nextVersion) => {
    const text = JSON.stringify({ format: "chariox-univer-workbook", version: 1, workbook: wb });
    await cSeq.emit({
      method: "Runtime.bindingCalled",
      sessionId: seqSession,
      params: { name: "__charioxAppCall", payload: JSON.stringify({ id: `w-${callSuffix}`, method: "write_file", params: { name: "wb.univer.json", text, offset: 0, final: true, offer: false } }) },
    });
    await tabsSeq.takeCalls();
    await tabsSeq.respond({ target_id: seqOpen.target_id, call_id: `w-${callSuffix}`, result: { written: text.length } });
    await cSeq.emit({
      method: "Runtime.bindingCalled",
      sessionId: seqSession,
      params: { name: "__charioxAppCall", payload: JSON.stringify({ id: `s-${callSuffix}`, method: "save_workbook", params: { name: "wb.univer.json", version: prevVersion } }) },
    });
    await tabsSeq.takeCalls();
    return tabsSeq.respond({ target_id: seqOpen.target_id, call_id: `s-${callSuffix}`, result: { version: nextVersion } });
  };
  const receiptA = (await saveWorkbook("a", wbA, 0, 1)).cutoverSaveReceipt;
  assert.ok(receiptA);
  const receiptB = (await saveWorkbook("b", wbB, 1, 2)).cutoverSaveReceipt;
  assert.ok(receiptB);

  // User edits back to A without saving (current durable revision on backend is B at version 2!).
  psSeq.set(seqSession, {
    fenced: false,
    draft: {
      dirty: true,
      entityId: "univer-seq",
      payload: { localStorage: { "chariox.univer.draft": JSON.stringify({ base: 2, workbook: wbA }) }, formDrafts: {} },
    },
  });
  const seqBegin = await tabsSeq.beginCutover({ operationId: "op-seq-1" });
  assert.equal(seqBegin.status, "holding", "A -> B -> unsaved A MUST NOT reconcile against superseded receipt A");
  assert.ok(seqBegin.blockers.some((b) => b.kind === "dirty_tab"));
  const seqItem = seqBegin.liveTabs[0];
  await assert.rejects(
    tabsSeq.resolveCutoverItem({
      itemId: seqItem.id,
      kind: "saved",
      sha256: seqItem.sha256,
      saveReceiptId: receiptA.saveReceiptId,
      savedRevision: receiptA.savedRevision,
    }),
    /does not match the current controller-verified backend save receipt/i,
  );

  // 3. Ordinary App preferences (theme, sidebar state) stay out of dirty-draft inventory on BOTH
  //    cold disk profiles and live pages, and do not break single-key reconciliation for a saved workbook draft!
  const prefOnlyProfile = join(dir, "pref-only-profile");
  const prefOnlyLs = join(prefOnlyProfile, "Default", "Local Storage", "leveldb");
  await mkdir(prefOnlyLs, { recursive: true });
  await writeFile(join(prefOnlyLs, "000001.log"), buildLevelDbLog([
    { key: Buffer.concat([Buffer.from("_https://app.univer-pref.invalid\0"), Buffer.from([1]), Buffer.from("theme")]), value: Buffer.concat([Buffer.from([1]), Buffer.from("dark")]) },
    { key: Buffer.concat([Buffer.from("_https://app.univer-pref.invalid\0"), Buffer.from([1]), Buffer.from("chariox.ui.sidebar")]), value: Buffer.concat([Buffer.from([1]), Buffer.from("collapsed")]) },
  ], 1));
  assert.deepEqual(await readProfileDraftsFromDisk(prefOnlyProfile), [], "ordinary App preferences must never be inventoried as dirty drafts");

  // Live page hook with ONLY ordinary preferences must also report dirty=false.
  const bridgeSrc = cSeq.sent.find((m) => m.method === "Page.addScriptToEvaluateOnNewDocument").params.source;
  const prefStorage = new Map([["theme", "dark"], ["sidebarWidth", "320"]]);
  const prefCtx = vm.createContext({
    document: {
      readyState: "complete",
      documentElement: { setAttribute() {}, removeAttribute() {} },
      addEventListener() {},
      querySelectorAll: () => [],
      body: { append() {} },
    },
    location: { pathname: "/" },
    localStorage: {
      get length() { return prefStorage.size; },
      key: (i) => [...prefStorage.keys()][i] ?? null,
      getItem: (k) => prefStorage.get(k) ?? null,
    },
    indexedDB: makeFakeIndexedDb().indexedDB,
    MutationObserver: class { observe() {} },
    queueMicrotask,
    setTimeout,
    clearTimeout,
    addEventListener() {},
    crypto: globalThis.crypto,
    __charioxAppCall() {},
  });
  vm.runInContext(bridgeSrc, prefCtx);
  const livePrefOnly = await prefCtx.__charioxCutoverProtectOutgoing("cutover", 1000, "op-pref-live");
  assert.equal(livePrefOnly.ok, true);
  assert.equal(livePrefOnly.dirty, false, "live page with only ordinary preferences must not report dirty");

  // Cold profile containing ordinary preferences ALONGSIDE a saved workbook draft:
  // only the registered draft key is inventoried and reconciles cleanly against the current save receipt!
  const prefWithDraftProfile = join(dir, "pref-with-draft-profile");
  const prefWithDraftLs = join(prefWithDraftProfile, "Default", "Local Storage", "leveldb");
  await mkdir(prefWithDraftLs, { recursive: true });
  const savedDraftJson = JSON.stringify({ base: 1, workbook: wbB });
  await writeFile(join(prefWithDraftLs, "000001.log"), buildLevelDbLog([
    { key: Buffer.concat([Buffer.from("_https://app.univer-pref.invalid\0"), Buffer.from([1]), Buffer.from("theme")]), value: Buffer.concat([Buffer.from([1]), Buffer.from("dark")]) },
    { key: Buffer.concat([Buffer.from("_https://app.univer-pref.invalid\0"), Buffer.from([1]), Buffer.from("chariox.univer.draft")]), value: Buffer.concat([Buffer.from([1]), Buffer.from(savedDraftJson)]) },
  ], 1));
  const diskWithPrefs = await readProfileDraftsFromDisk(prefWithDraftProfile);
  assert.equal(diskWithPrefs.length, 1);
  assert.equal(diskWithPrefs[0].storageKey, "chariox.univer.draft");
  assert.doesNotMatch(diskWithPrefs[0].payloadBytes.toString("utf8"), /"theme"/);

  const { browser: bPref, connection: cPref } = fakeCutoverBrowser();
  const tabsPref = new AppTabs(bPref, { cutover: { profileDir: prefWithDraftProfile, recoveryDir } });
  const prefOpen = await tabsPref.open({ origin_label: "univer-pref", installation_id: "univer-pref", assets: [asset("index.html", "<p>p</p>")] });
  const prefSession = [...tabsPref.apps.keys()][0];
  await cPref.emit({ method: "Page.frameNavigated", sessionId: prefSession, params: { frame: { loaderId: "doc-pref-1" } } });
  const wbBText = JSON.stringify({ format: "chariox-univer-workbook", version: 1, workbook: wbB });
  await cPref.emit({
    method: "Runtime.bindingCalled",
    sessionId: prefSession,
    params: { name: "__charioxAppCall", payload: JSON.stringify({ id: "pw-1", method: "write_file", params: { name: "wb.univer.json", text: wbBText, offset: 0, final: true, offer: false } }) },
  });
  await tabsPref.takeCalls();
  await tabsPref.respond({ target_id: prefOpen.target_id, call_id: "pw-1", result: { written: wbBText.length } });
  await cPref.emit({
    method: "Runtime.bindingCalled",
    sessionId: prefSession,
    params: { name: "__charioxAppCall", payload: JSON.stringify({ id: "ps-1", method: "save_workbook", params: { name: "wb.univer.json", version: 1 } }) },
  });
  await tabsPref.takeCalls();
  await tabsPref.respond({ target_id: prefOpen.target_id, call_id: "ps-1", result: { version: 2 } });

  const prefBegin = await tabsPref.beginCutover({ operationId: "op-pref-reconcile" });
  assert.equal(prefBegin.status, "ready", "preferences alongside a saved workbook draft must not break reconciliation");
  assert.equal(prefBegin.blockers.length, 0);
});

// Real LevelDB WAL (`000003.log`, 445 bytes) captured verbatim from Google Chrome 158.0.8127.89
// on `https://app.univer.invalid` via Fetch interception, storing:
// - ordinary preference `theme = "dark"`
// - registered draft `chariox.univer.draft` with Latin-1 `café` (`0x63 0x61 0x66 0xe9` under tag 1)
// - legacy beforeUpdate draft `editorDraft` with Latin-1 `legacy-café` indexed by `chariox.cutover.draft-keys.v1`
const REAL_CHROME_158_LS_LATIN1_LOG = Buffer.from(
  "9a1bdc35170001010000000000000001000000010756455253494f4e01316f631c3e980101020000000000000006000000013a5f68747470733a2f2f6170702e756e697665722e696e76616c6964000163686172696f782e6375746f7665722e64726166742d6b6579732e763110015b22656469746f724472616674225d01315f68747470733a2f2f6170702e756e697665722e696e76616c6964000163686172696f782e756e697665722e647261667436017b2262617365223a312c22776f726b626f6f6b223a7b226964223a22776f726b626f6f6b222c226e616d65223a22636166e9227d7d01285f68747470733a2f2f6170702e756e697665722e696e76616c69640001656469746f72447261667421017b2262617365223a322c227469746c65223a226c65676163792d636166e9227d01225f68747470733a2f2f6170702e756e697665722e696e76616c696400017468656d6505016461726b01254d4554414143434553533a68747470733a2f2f6170702e756e697665722e696e76616c69640908abdee998dd87f017011f4d4554413a68747470733a2f2f6170702e756e697665722e696e76616c69640c08abdee998dd87f01710b101",
  "hex",
);

test("legacy beforeUpdate keys survive live + cold inventory alongside preferences, Chrome 158 Latin-1 café decodes losslessly, and Saved resolutions do not survive superseding save + controller restart", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-r10-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");

  // 1. Live legacy beforeUpdate handler writing an ordinary key (`editorDraft`) alongside a
  //    preference (`theme`): live capture preserves `editorDraft`, indexes it in
  //    `chariox.cutover.draft-keys.v1`, and excludes `theme`.
  const { browser: bLeg, connection: cLeg } = fakeCutoverBrowser();
  const tabsLeg = new AppTabs(bLeg, { cutover: { recoveryDir } });
  await tabsLeg.open({ origin_label: "legacy-app", installation_id: "legacy-app", assets: [asset("index.html", "<p>leg</p>")] });
  const bridgeSrc = cLeg.sent.find((m) => m.method === "Page.addScriptToEvaluateOnNewDocument").params.source;
  const storage = new Map([["theme", "dark"]]);
  const legCtx = vm.createContext({
    document: {
      readyState: "complete",
      documentElement: { setAttribute() {}, removeAttribute() {} },
      addEventListener() {},
      querySelectorAll: () => [],
      body: { append() {} },
    },
    location: { pathname: "/" },
    localStorage: {
      get length() { return storage.size; },
      key: (i) => [...storage.keys()][i] ?? null,
      getItem: (k) => storage.get(k) ?? null,
      setItem: (k, v) => { storage.set(String(k), String(v)); },
      removeItem: (k) => { storage.delete(String(k)); },
    },
    indexedDB: makeFakeIndexedDb().indexedDB,
    MutationObserver: class { observe() {} },
    queueMicrotask,
    setTimeout,
    clearTimeout,
    addEventListener() {},
    crypto: globalThis.crypto,
    __charioxAppCall() {},
  });
  vm.runInContext(bridgeSrc, legCtx);
  legCtx.chariox.view.beforeUpdate(() => {
    legCtx.localStorage.setItem("editorDraft", JSON.stringify({ base: 2, title: "legacy-café" }));
  });
  const liveLegacy = await legCtx.__charioxCutoverProtectOutgoing("cutover", 1000, "op-leg");
  assert.equal(liveLegacy.ok, true);
  assert.equal(liveLegacy.dirty, true);
  assert.ok(liveLegacy.payload.localStorage.editorDraft, "legacy beforeUpdate key MUST be captured");
  assert.equal(liveLegacy.payload.localStorage.theme, undefined, "ordinary preference MUST stay out of live drafts");
  assert.deepEqual(JSON.parse(storage.get("chariox.cutover.draft-keys.v1")), ["editorDraft"]);

  // 2. Real Chrome 158 Latin-1 LocalStorage fixture (`REAL_CHROME_158_LS_LATIN1_LOG`):
  //    - decodes tag-1 Latin-1 `café` cleanly (ZERO U+FFFD replacement characters)
  //    - preserves BOTH `chariox.univer.draft` and indexed legacy `editorDraft`, skipping `theme`
  //    - reconciles the Latin-1 on-disk Univer draft against a UTF-8 `save_workbook` receipt for `café`!
  const chromeProfile = join(dir, "chrome-latin1-profile");
  const chromeLs = join(chromeProfile, "Default", "Local Storage", "leveldb");
  await mkdir(chromeLs, { recursive: true });
  await writeFile(join(chromeLs, "000003.log"), REAL_CHROME_158_LS_LATIN1_LOG);
  const diskDrafts = await readProfileDraftsFromDisk(chromeProfile);
  assert.equal(diskDrafts.length, 2, "must inventory chariox.univer.draft + indexed editorDraft and skip theme");
  const univerLatin1 = diskDrafts.find((d) => d.storageKey === "chariox.univer.draft");
  const legacyLatin1 = diskDrafts.find((d) => d.storageKey === "editorDraft");
  assert.ok(univerLatin1 && legacyLatin1);
  const univerParsed = JSON.parse(JSON.parse(univerLatin1.payloadBytes.toString("utf8"))["chariox.univer.draft"]);
  const legacyParsed = JSON.parse(JSON.parse(legacyLatin1.payloadBytes.toString("utf8")).editorDraft);
  assert.equal(univerParsed.workbook.name, "café");
  assert.doesNotMatch(univerLatin1.payloadBytes.toString("utf8"), /\uFFFD/);
  assert.equal(legacyParsed.title, "legacy-café");
  assert.doesNotMatch(legacyLatin1.payloadBytes.toString("utf8"), /\uFFFD/);

  // Verify the Latin-1 on-disk Univer draft matches a UTF-8 `save_workbook` receipt for `café`!
  const { browser: bLat, connection: cLat } = fakeCutoverBrowser();
  const tabsLat = new AppTabs(bLat, { cutover: { profileDir: chromeProfile, recoveryDir } });
  const latOpen = await tabsLat.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>u</p>")] });
  const latSession = [...tabsLat.apps.keys()][0];
  await cLat.emit({ method: "Page.frameNavigated", sessionId: latSession, params: { frame: { loaderId: "doc-lat-1" } } });
  const cafeFile = JSON.stringify({ format: "chariox-univer-workbook", version: 1, workbook: { id: "workbook", name: "café" } });
  await cLat.emit({
    method: "Runtime.bindingCalled",
    sessionId: latSession,
    params: { name: "__charioxAppCall", payload: JSON.stringify({ id: "cw-1", method: "write_file", params: { name: "wb.univer.json", text: cafeFile, offset: 0, final: true, offer: false } }) },
  });
  await tabsLat.takeCalls();
  await tabsLat.respond({ target_id: latOpen.target_id, call_id: "cw-1", result: { written: Buffer.byteLength(cafeFile) } });
  await cLat.emit({
    method: "Runtime.bindingCalled",
    sessionId: latSession,
    params: { name: "__charioxAppCall", payload: JSON.stringify({ id: "cs-1", method: "save_workbook", params: { name: "wb.univer.json", version: 1 } }) },
  });
  await tabsLat.takeCalls();
  await tabsLat.respond({ target_id: latOpen.target_id, call_id: "cs-1", result: { version: 2 } });
  const latBegin = await tabsLat.beginCutover({ operationId: "op-latin1" });
  // Only legacy `editorDraft` should remain as a blocker; `chariox.univer.draft` (`café`) reconciled!
  assert.equal(latBegin.blockers.length, 1);
  assert.match(latBegin.blockers[0].itemId, /editorDraft/);

  // 3. Persisted A Saved resolution -> superseding Save B (leaving LocalStorage + outgoing copy at A)
  //    -> controller restart: BOTH cold profile draft AND outgoing recovery copy MUST HOLD!
  const restartDir = join(dir, "restart-recovery");
  const restartProfile = join(dir, "restart-profile");
  const restartLs = join(restartProfile, "Default", "Local Storage", "leveldb");
  await mkdir(restartLs, { recursive: true });
  const wbA = { id: "workbook", name: "Workbook", sheetOrder: ["sheet1"], sheets: { sheet1: { id: "sheet1", name: "Sheet1", cellData: { 0: { 0: { v: "RESTART_A" } } } } } };
  const wbB = { id: "workbook", name: "Workbook", sheetOrder: ["sheet1"], sheets: { sheet1: { id: "sheet1", name: "Sheet1", cellData: { 0: { 0: { v: "RESTART_B" } } } } } };
  const draftAJson = JSON.stringify({ base: 1, workbook: wbA });
  await writeFile(join(restartLs, "000001.log"), buildLevelDbLog([
    {
      key: Buffer.concat([Buffer.from("_https://app.univer-restart.invalid\0"), Buffer.from([1]), Buffer.from("chariox.univer.draft")]),
      value: Buffer.concat([Buffer.from([1]), Buffer.from(draftAJson)]),
    },
  ], 1));

  // Controller instance 1: create an outgoing recovery copy for A, save A (rev 2), reconcile A,
  // simulate a persisted Saved entry on disk for BOTH profile draft A and outgoing copy A,
  // then save superseding B (rev 3) while leaving LocalStorage untouched at A!
  const { browser: bR1, connection: cR1, pageState: psR1 } = fakeCutoverBrowser();
  const tabsR1 = new AppTabs(bR1, { cutover: { profileDir: restartProfile, recoveryDir: restartDir } });
  const r1Open = await tabsR1.open({ origin_label: "univer-restart", installation_id: "univer-restart", assets: [asset("index.html", "<p>v1</p>")] });
  const r1Session = [...tabsR1.apps.keys()][0];
  await cR1.emit({ method: "Page.frameNavigated", sessionId: r1Session, params: { frame: { loaderId: "doc-r1" } } });
  psR1.set(r1Session, {
    fenced: false,
    draft: { dirty: true, entityId: "univer-restart", payload: { localStorage: { "chariox.univer.draft": draftAJson }, formDrafts: {} } },
  });
  await tabsR1.reload({ target_id: r1Open.target_id, assets: [asset("index.html", "<p>v2</p>")] });
  const outgoingA = [...tabsR1.cutover.outgoingCopies.values()][0];
  assert.ok(outgoingA, "reload must write outgoing recovery copy for A");
  psR1.set(r1Session, { fenced: false, draft: { dirty: false } });

  const commitSaveR1 = async (tag, wb, prevV, nextV) => {
    const text = JSON.stringify({ format: "chariox-univer-workbook", version: 1, workbook: wb });
    await cR1.emit({
      method: "Runtime.bindingCalled",
      sessionId: r1Session,
      params: { name: "__charioxAppCall", payload: JSON.stringify({ id: `rw-${tag}`, method: "write_file", params: { name: "wb.univer.json", text, offset: 0, final: true, offer: false } }) },
    });
    await tabsR1.takeCalls();
    await tabsR1.respond({ target_id: r1Open.target_id, call_id: `rw-${tag}`, result: { written: text.length } });
    await cR1.emit({
      method: "Runtime.bindingCalled",
      sessionId: r1Session,
      params: { name: "__charioxAppCall", payload: JSON.stringify({ id: `rs-${tag}`, method: "save_workbook", params: { name: "wb.univer.json", version: prevV } }) },
    });
    await tabsR1.takeCalls();
    return (await tabsR1.respond({ target_id: r1Open.target_id, call_id: `rs-${tag}`, result: { version: nextV } })).cutoverSaveReceipt;
  };
  const rcptA = await commitSaveR1("a", wbA, 1, 2);
  const r1Begin = await tabsR1.beginCutover({ operationId: "op-r1" });
  assert.equal(r1Begin.status, "ready", "live session with current receipt A reconciles cleanly");
  const profA = r1Begin.profileDrafts[0];
  await tabsR1.abortCutover({ operationId: "op-r1" });
  // Explicitly write a legacy persisted `Saved` entry into verified-resolutions.json for BOTH
  // profile draft A and outgoing copy A to prove neither bypasses verification after restart!
  await writeFile(
    join(restartDir, "verified-resolutions.json"),
    JSON.stringify({
      schema: "chariox.app-cutover-resolutions.v1",
      resolutions: {
        [`${profA.id}:${profA.sha256}`]: { itemId: profA.id, kind: "saved", savedRevision: "2", saveReceiptId: rcptA.saveReceiptId, sha256: profA.sha256 },
        [`${outgoingA.id}:${outgoingA.sha256}`]: { itemId: outgoingA.id, kind: "saved", savedRevision: "2", saveReceiptId: rcptA.saveReceiptId, sha256: outgoingA.sha256 },
      },
    }),
  );
  // Now Save B (rev 3) supersedes A while LocalStorage + outgoing copy remain untouched at A!
  await commitSaveR1("b", wbB, 2, 3);

  // Controller instance 2 (fresh restart pointing at same profileDir & recoveryDir):
  const { browser: bR2 } = fakeCutoverBrowser();
  const tabsR2 = new AppTabs(bR2, { cutover: { profileDir: restartProfile, recoveryDir: restartDir } });
  const r2Begin = await tabsR2.beginCutover({ operationId: "op-r2-after-restart" });
  assert.equal(r2Begin.status, "holding", "restarted controller MUST NOT accept stale persisted Saved resolution after superseding Save B");
  assert.ok(r2Begin.blockers.some((b) => b.kind === "profile_draft" && b.itemId === profA.id), "cold profile draft A must hold after restart");
  assert.ok(r2Begin.blockers.some((b) => b.kind === "outgoing_draft" && b.itemId === outgoingA.id), "outgoing recovery copy A must hold after restart");
});

// Real LevelDB WAL (`000003.log`, 285 bytes) captured verbatim from Google Chrome 158.0.8127.89
// on `https://app.legacy-notes.invalid` WITHOUT any `chariox.cutover.draft-keys.v1` index
// (matching a cold profile produced by the previous bridge before L17):
// - ordinary preference `theme = "dark"`
// - legacy beforeUpdate draft `editorDraft = '{"base":2,"title":"legacy-café"}'` (Latin-1 `0xe9`)
const REAL_CHROME_158_PREINDEX_LS_LOG = Buffer.from(
  "9a1bdc35170001010000000000000001000000010756455253494f4e01315338b9f6f80001020000000000000004000000012e5f68747470733a2f2f6170702e6c65676163792d6e6f7465732e696e76616c69640001656469746f72447261667421017b2262617365223a322c227469746c65223a226c65676163792d636166e9227d01285f68747470733a2f2f6170702e6c65676163792d6e6f7465732e696e76616c696400017468656d6505016461726b012b4d4554414143434553533a68747470733a2f2f6170702e6c65676163792d6e6f7465732e696e76616c69640908efcf94d2e887f01701254d4554413a68747470733a2f2f6170702e6c65676163792d6e6f7465732e696e76616c69640b08efcf94d2e887f0171038",
  "hex",
);

test("pre-index cold Chrome profile preserves legacy draft while skipping preference, Univer save slot supersedes distinct workbook IDs, and real Chromium preserves FormData under fence", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-r11-"));
  t.after(() => rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const recoveryDir = join(dir, "recovery");

  // 1. Cold real Chrome 158 profile produced by the PREVIOUS bridge (NO draft-keys index!):
  //    MUST preserve `editorDraft` (Latin-1 `legacy-café`) in both inventory and durable recovery
  //    store while keeping `theme = "dark"` out of dirty drafts.
  const preIndexProfile = join(dir, "pre-index-profile");
  const preIndexLs = join(preIndexProfile, "Default", "Local Storage", "leveldb");
  await mkdir(preIndexLs, { recursive: true });
  await writeFile(join(preIndexLs, "000003.log"), REAL_CHROME_158_PREINDEX_LS_LOG);
  const preDisk = await readProfileDraftsFromDisk(preIndexProfile);
  assert.equal(preDisk.length, 1, "unclassified pre-index profile must preserve editorDraft and skip scalar preference theme");
  assert.equal(preDisk[0].storageKey, "editorDraft");
  assert.equal(JSON.parse(JSON.parse(preDisk[0].payloadBytes.toString("utf8")).editorDraft).title, "legacy-café");

  const { browser: bPre } = fakeCutoverBrowser();
  const tabsPre = new AppTabs(bPre, { cutover: { profileDir: preIndexProfile, recoveryDir } });
  const preBegin = await tabsPre.beginCutover({ operationId: "op-pre-index" });
  assert.equal(preBegin.status, "holding");
  assert.equal(preBegin.profileDrafts.length, 1);
  assert.ok(preBegin.profileDrafts[0].copyPath, "unclassified legacy draft must be durably copied to recoveryDir");

  // 2. Univer single backend storage slot (`workbook`):
  //    Retained outgoing recovery copy for workbook A (`id: "wb-alpha"`, saved at rev 1),
  //    followed by saving workbook B (`id: "wb-beta"`, DIFFERENT embedded ID!, saved at rev 2):
  //    B overwrites Univer's single installation slot, so A MUST NOT reconcile against historical R1!
  const { browser: bSlot, connection: cSlot, pageState: psSlot } = fakeCutoverBrowser();
  const tabsSlot = new AppTabs(bSlot, { cutover: { recoveryDir } });
  const slotOpen = await tabsSlot.open({ origin_label: "univer-slot", installation_id: "univer-slot", assets: [asset("index.html", "<p>u</p>")] });
  const slotSession = [...tabsSlot.apps.keys()][0];
  await cSlot.emit({ method: "Page.frameNavigated", sessionId: slotSession, params: { frame: { loaderId: "doc-slot-1" } } });
  const wbAlpha = { id: "wb-alpha", name: "Alpha", sheetOrder: ["s1"], sheets: { s1: { id: "s1", name: "S1", cellData: { 0: { 0: { v: "ALPHA" } } } } } };
  const wbBeta = { id: "wb-beta", name: "Beta", sheetOrder: ["s1"], sheets: { s1: { id: "s1", name: "S1", cellData: { 0: { 0: { v: "BETA" } } } } } };
  psSlot.set(slotSession, {
    fenced: false,
    draft: { dirty: true, entityId: "univer-slot", payload: { localStorage: { "chariox.univer.draft": JSON.stringify({ base: 0, workbook: wbAlpha }) }, formDrafts: {} } },
  });
  await tabsSlot.reload({ target_id: slotOpen.target_id, assets: [asset("index.html", "<p>v2</p>")] });
  psSlot.set(slotSession, { fenced: false, draft: { dirty: false } });
  const commitSlotSave = async (tag, wb, prevV, nextV) => {
    const text = JSON.stringify({ format: "chariox-univer-workbook", version: 1, workbook: wb });
    await cSlot.emit({
      method: "Runtime.bindingCalled",
      sessionId: slotSession,
      params: { name: "__charioxAppCall", payload: JSON.stringify({ id: `sw-${tag}`, method: "write_file", params: { name: `save-${tag}.univer.json`, text, offset: 0, final: true, offer: false } }) },
    });
    await tabsSlot.takeCalls();
    await tabsSlot.respond({ target_id: slotOpen.target_id, call_id: `sw-${tag}`, result: { written: text.length } });
    await cSlot.emit({
      method: "Runtime.bindingCalled",
      sessionId: slotSession,
      params: { name: "__charioxAppCall", payload: JSON.stringify({ id: `ss-${tag}`, method: "save_workbook", params: { name: `save-${tag}.univer.json`, version: prevV } }) },
    });
    await tabsSlot.takeCalls();
    return (await tabsSlot.respond({ target_id: slotOpen.target_id, call_id: `ss-${tag}`, result: { version: nextV } })).cutoverSaveReceipt;
  };
  await commitSlotSave("alpha", wbAlpha, 0, 1);
  await commitSlotSave("beta", wbBeta, 1, 2);

  const slotBegin = await tabsSlot.beginCutover({ operationId: "op-univer-slot" });
  assert.equal(slotBegin.status, "holding", "saving workbook B with a distinct embedded ID overwrites Univer's single slot and MUST supersede A");
  assert.ok(slotBegin.blockers.some((b) => b.kind === "outgoing_draft"));

  // 3. Real Chromium test of the actual bridge with a FormData-based beforeUpdate handler on a
  //    checkbox-only + radio form: fencing MUST NOT empty `new FormData(form)` and MUST still
  //    block real pointer clicks from toggling controls while fenced!
  const chromeCandidates = [
    process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE,
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/usr/bin/google-chrome",
  ].filter(Boolean);
  const chromePath = chromeCandidates.find((p) => {
    try { accessSync(p, fsConstants.X_OK); return true; } catch { return false; }
  });
  if (chromePath) {
    const bridgeSrc = cSlot.sent.find((m) => m.method === "Page.addScriptToEvaluateOnNewDocument").params.source;
    const chromeProfile = join(dir, "real-chrome-formdata");
    const proc = spawn(chromePath, [
      "--headless=new", "--no-sandbox", "--disable-gpu",
      "--remote-debugging-port=0", "--ignore-certificate-errors",
      `--user-data-dir=${chromeProfile}`, "about:blank",
    ], { stdio: ["ignore", "pipe", "pipe"] });
    t.after(() => { try { proc.kill("SIGKILL"); } catch {} });
    let stderr = "";
    const wsUrl = await new Promise((resolve, reject) => {
      const startupTimer = setTimeout(() => reject(new Error(`Chromium DevTools startup timeout: ${stderr}`)), 10_000);
      startupTimer.unref?.();
      proc.stderr.on("data", (chunk) => {
        stderr += chunk.toString();
        const m = /DevTools listening on (ws:\/\/\S+)/.exec(stderr);
        if (m) { clearTimeout(startupTimer); resolve(m[1]); }
      });
    });
    const ws = new WebSocket(wsUrl);
    t.after(() => { try { ws.close(); } catch {} });
    await new Promise((r) => ws.addEventListener("open", r, { once: true }));
    let seq = 0;
    const pending = new Map();
    let navDone;
    const navPromise = new Promise((r) => { navDone = r; });
    ws.addEventListener("message", (ev) => {
      const msg = JSON.parse(ev.data.toString());
      if (msg.id && pending.has(msg.id)) {
        const p = pending.get(msg.id);
        pending.delete(msg.id);
        p.resolve(msg.result);
      } else if (msg.method === "Fetch.requestPaused") {
        const html = `<!doctype html><form id="prefs-form">
          <input id="agree" type="checkbox" name="agree" value="yes">
          <input id="plan-pro" type="radio" name="plan" value="pro">
        </form><script>
          window.chariox.view.beforeUpdate(() => {
            const data = Object.fromEntries(new FormData(document.getElementById("prefs-form")).entries());
            localStorage.setItem("formDataDraft", JSON.stringify(data));
          });
        </script>`;
        ws.send(JSON.stringify({
          id: ++seq,
          sessionId: msg.sessionId,
          method: "Fetch.fulfillRequest",
          params: {
            requestId: msg.params.requestId,
            responseCode: 200,
            responseHeaders: [{ name: "content-type", value: "text/html; charset=utf-8" }],
            body: Buffer.from(html).toString("base64"),
          },
        }));
      } else if (msg.method === "Page.loadEventFired") {
        navDone();
      }
    });
    const send = (method, params = {}, sessionId = undefined) => new Promise((resolve) => {
      const id = ++seq;
      pending.set(id, { resolve });
      ws.send(JSON.stringify(sessionId ? { id, sessionId, method, params } : { id, method, params }));
    });
    const { targetId } = await send("Target.createTarget", { url: "about:blank" });
    const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
    await send("Page.enable", {}, sessionId);
    await send("Runtime.enable", {}, sessionId);
    await send("Runtime.addBinding", { name: "__charioxAppCall" }, sessionId);
    await send("Page.addScriptToEvaluateOnNewDocument", { source: bridgeSrc }, sessionId);
    await send("Fetch.enable", { patterns: [{ urlPattern: "https://app.univer-slot.invalid/*" }] }, sessionId);
    await send("Page.navigate", { url: "https://app.univer-slot.invalid/" }, sessionId);
    await navPromise;

    // Check both checkbox and radio button, then run the actual cutover capture hook under fence!
    await send("Runtime.evaluate", {
      expression: `(() => { document.getElementById("agree").checked = true; document.getElementById("plan-pro").checked = true; })()`,
    }, sessionId);
    const evalRes = await send("Runtime.evaluate", {
      expression: `globalThis.__charioxCutoverProtectOutgoing("cutover", 5000, "op-real-chrome")`,
      awaitPromise: true,
      returnByValue: true,
    }, sessionId);
    const capturedReal = evalRes?.result?.value;
    assert.equal(capturedReal?.ok, true, `real Chrome eval failed: ${JSON.stringify(evalRes)}`);
    assert.equal(capturedReal?.dirty, true, "checkbox-only FormData beforeUpdate handler MUST capture dirty draft under fence");
    assert.deepEqual(
      JSON.parse(capturedReal.payload.localStorage.formDataDraft),
      { agree: "yes", plan: "pro" },
      "real Chromium new FormData(form) MUST include checked checkbox and radio values while fenced",
    );

    // Real pointer click via CDP Input.dispatchMouseEvent while fenced MUST NOT untoggle checkbox!
    const rectRes = await send("Runtime.evaluate", {
      expression: `(() => { const r = document.getElementById("agree").getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`,
      returnByValue: true,
    }, sessionId);
    const pt = rectRes.result.value;
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x: pt.x, y: pt.y, button: "left", clickCount: 1 }, sessionId);
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: pt.x, y: pt.y, button: "left", clickCount: 1 }, sessionId);
    const stillChecked = await send("Runtime.evaluate", {
      expression: `document.getElementById("agree").checked`,
      returnByValue: true,
    }, sessionId);
    assert.equal(stillChecked.result.value, true, "real pointer click on checkbox MUST be blocked while cutover fence is active");

    const exited = new Promise((r) => proc.once("close", r));
    await send("Browser.close");
    ws.close();
    await exited;
  }
});

test("delayed uncaptured discard after replacement Begin is rejected, superseding save between Begin and Verify invalidates Saved, and partial draft index preserves separate pre-index drafts", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cutover-r12-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");

  // 1. Finding 1: Delayed uncaptured discard confirmation for op-A sent AFTER op-A was replaced
  //    by op-B on the exact same `tab:<targetId>` MUST be rejected and leave op-B held!
  const { browser: bUn, connection: cUn, pageState: psUn } = fakeCutoverBrowser();
  const tabsUn = new AppTabs(bUn, { cutover: { recoveryDir } });
  await tabsUn.open({ origin_label: "uncap-op", installation_id: "uncap-op", assets: [asset("index.html", "<p>u</p>")] });
  const unSession = [...tabsUn.apps.keys()][0];
  await cUn.emit({ method: "Page.frameNavigated", sessionId: unSession, params: { frame: { loaderId: "doc-un-1" } } });
  psUn.set(unSession, { fenced: false, draft: { ok: false, hookInstalled: true, code: "before_update_failed", message: "capture failed" } });

  const beginA = await tabsUn.beginCutover({ operationId: "op-uncap-A" });
  assert.equal(beginA.status, "holding");
  const itemA = beginA.liveTabs[0];
  await tabsUn.abortCutover({ operationId: "op-uncap-A" });

  // Replacement op-B starts for the exact same tab:<targetId> after further edits.
  const beginB = await tabsUn.beginCutover({ operationId: "op-uncap-B" });
  assert.equal(beginB.status, "holding");
  assert.equal(beginB.liveTabs[0].id, itemA.id);

  // Delayed discard confirmation bound to op-A MUST fail and MUST NOT clear op-B!
  await assert.rejects(
    tabsUn.resolveCutoverItem({
      itemId: itemA.id,
      kind: "discarded",
      operationId: "op-uncap-A",
      _authenticatedOwner: "owner-1",
      confirmedBy: "owner-1",
      confirmedItemId: itemA.id,
      acknowledgeCaptureFailure: true,
      confirmedReason: "stale op-A approval",
    }),
    /operation mismatch|not the active capture/i,
  );
  assert.equal(tabsUn.verifyCutover({ operationId: "op-uncap-B" }).ready, false, "op-B must remain held after stale op-A confirmation");

  // Confirming with op-B's operationId succeeds cleanly!
  await tabsUn.resolveCutoverItem({
    itemId: itemA.id,
    kind: "discarded",
    operationId: "op-uncap-B",
    _authenticatedOwner: "owner-1",
    confirmedBy: "owner-1",
    confirmedItemId: itemA.id,
    acknowledgeCaptureFailure: true,
    confirmedReason: "fresh op-B approval",
  });
  assert.equal(tabsUn.verifyCutover({ operationId: "op-uncap-B" }).ready, true);

  // 2. Finding 2: Superseding save B arriving between Begin (reconciled against Save A) and Verify/CommitStop
  //    MUST immediately invalidate the Saved resolution for A!
  const { browser: bSup, connection: cSup, pageState: psSup } = fakeCutoverBrowser();
  const tabsSup = new AppTabs(bSup, { cutover: { recoveryDir } });
  const supOpen = await tabsSup.open({ origin_label: "univer-sup", installation_id: "univer-sup", assets: [asset("index.html", "<p>u</p>")] });
  const supSession = [...tabsSup.apps.keys()][0];
  await cSup.emit({ method: "Page.frameNavigated", sessionId: supSession, params: { frame: { loaderId: "doc-sup-1" } } });
  const wb1 = { id: "workbook", name: "Workbook", sheetOrder: ["s1"], sheets: { s1: { id: "s1", name: "S1", cellData: { 0: { 0: { v: "SAVED_A" } } } } } };
  const wb2 = { id: "workbook", name: "Workbook", sheetOrder: ["s1"], sheets: { s1: { id: "s1", name: "S1", cellData: { 0: { 0: { v: "SUPERSEDE_B" } } } } } };
  psSup.set(supSession, {
    fenced: false,
    draft: { dirty: true, entityId: "univer-sup", payload: { localStorage: { "chariox.univer.draft": JSON.stringify({ base: 0, workbook: wb1 }) }, formDrafts: {} } },
  });
  const saveSup = async (tag, wb, prevV, nextV) => {
    const text = JSON.stringify({ format: "chariox-univer-workbook", version: 1, workbook: wb });
    await cSup.emit({
      method: "Runtime.bindingCalled",
      sessionId: supSession,
      params: { name: "__charioxAppCall", payload: JSON.stringify({ id: `supw-${tag}`, method: "write_file", params: { name: `save-${tag}.univer.json`, text, offset: 0, final: true, offer: false } }) },
    });
    await tabsSup.takeCalls();
    await tabsSup.respond({ target_id: supOpen.target_id, call_id: `supw-${tag}`, result: { written: text.length } });
    await cSup.emit({
      method: "Runtime.bindingCalled",
      sessionId: supSession,
      params: { name: "__charioxAppCall", payload: JSON.stringify({ id: `sups-${tag}`, method: "save_workbook", params: { name: `save-${tag}.univer.json`, version: prevV } }) },
    });
    await tabsSup.takeCalls();
    return tabsSup.respond({ target_id: supOpen.target_id, call_id: `sups-${tag}`, result: { version: nextV } });
  };
  await saveSup("a", wb1, 0, 1);
  const supBegin = await tabsSup.beginCutover({ operationId: "op-sup" });
  assert.equal(supBegin.status, "ready", "Begin reconciles draft A against current Save A");
  assert.equal(tabsSup.verifyCutover({ operationId: "op-sup" }).ready, true);

  // While cutover is held (before CommitStop!), a superseding Save B commits to Univer's slot!
  await saveSup("b", wb2, 1, 2);
  const verifyAfterSup = tabsSup.verifyCutover({ operationId: "op-sup" });
  assert.equal(verifyAfterSup.ready, false, "Verify/CommitStop MUST revalidate Saved resolutions and block after superseding Save B");
  assert.ok(verifyAfterSup.blockers.some((b) => b.kind === "dirty_tab"));

  // 3. Finding 3: Cold profile with BOTH a partial `chariox.cutover.draft-keys.v1` index for doc2Draft
  //    AND a separate pre-index `editorDraft` on the SAME origin (plus `theme` and an explicitly
  //    classified `chariox.cutover.preference-keys.v1` entry) MUST preserve BOTH drafts!
  const partialProfile = join(dir, "partial-index-profile");
  const partialLs = join(partialProfile, "Default", "Local Storage", "leveldb");
  await mkdir(partialLs, { recursive: true });
  const originPrefix = Buffer.from("_https://app.partial-legacy.invalid\0");
  const makeLsRec = (k, v) => ({
    key: Buffer.concat([originPrefix, Buffer.from([1]), Buffer.from(k, "latin1")]),
    value: Buffer.concat([Buffer.from([1]), Buffer.from(v, "latin1")]),
  });
  await writeFile(join(partialLs, "000001.log"), buildLevelDbLog([
    makeLsRec("chariox.cutover.draft-keys.v1", JSON.stringify(["doc2Draft"])),
    makeLsRec("chariox.cutover.preference-keys.v1", JSON.stringify(["customUiCache"])),
    makeLsRec("doc2Draft", JSON.stringify({ base: 1, body: "indexed-doc-2" })),
    makeLsRec("editorDraft", JSON.stringify({ base: 1, body: "pre-index-doc-1" })),
    makeLsRec("theme", "dark"),
    makeLsRec("customUiCache", "opaque-pref-token"),
  ], 1));
  const partialDrafts = await readProfileDraftsFromDisk(partialProfile);
  assert.deepEqual(
    partialDrafts.map((d) => d.storageKey).sort(),
    ["doc2Draft", "editorDraft"],
    "partial draft index MUST NOT drop a separate pre-index draft on the same origin",
  );
});

test("Review 6154925563: reject repeated Begin with same operationId, fence before settlement timeout, and keep unfenced Tabs blocking discard/shutdown", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-r13-"));
  t.after(() => rm(dir, { recursive: true, force: true }));

  // 1. Finding 1: Repeated Begin with the same operationId MUST be rejected so a delayed
  //    uncaptured discard for capture #1 can never bind to a replacement capture under the same ID.
  const { browser: bDup, pageState: psDup } = fakeCutoverBrowser();
  const tabsDup = new AppTabs(bDup, { cutover: { recoveryDir: join(dir, "rec-dup") } });
  const dupOpen = await tabsDup.open({ origin_label: "dup-op", installation_id: "inst-dup", assets: [asset("index.html", "<p>d</p>")] });
  const dupSession = [...tabsDup.apps.keys()][0];
  psDup.set(dupSession, {
    fenced: false,
    draft: { ok: false, hookInstalled: true, code: "app_cutover_capture_failed", message: "capture failed" },
  });
  const firstBegin = await tabsDup.beginCutover({ operationId: "op-unique-1" });
  assert.equal(firstBegin.status, "holding");
  const firstCutoverId = firstBegin.cutoverId;
  await assert.rejects(
    tabsDup.beginCutover({ operationId: "op-unique-1" }),
    /app_cutover_operation_reused|already used/i,
    "repeated Begin with the same operationId MUST be rejected without replacing the active capture",
  );
  assert.equal(tabsDup.cutover.active?.id, firstCutoverId, "rejected repeated Begin must leave original capture intact");
  await tabsDup.abortCutover({ operationId: "op-unique-1" });
  await assert.rejects(
    tabsDup.beginCutover({ operationId: "op-unique-1" }),
    /aborted|already used/i,
    "aborted operationId cannot be reused for a replacement Begin either",
  );

  // 2. Finding 3a: Settlement timeout MUST still leave the Tab physically fenced BEFORE waiting
  //    for in-flight mutations, so the page cannot remain interactive during discard approval.
  const { browser: bSettle, pageState: psSettle } = fakeCutoverBrowser();
  const tabsSettle = new AppTabs(bSettle, { cutover: { recoveryDir: join(dir, "rec-settle"), captureTimeoutMs: 30 } });
  const settleOpen = await tabsSettle.open({ origin_label: "settle-op", installation_id: "inst-settle", assets: [asset("index.html", "<p>s</p>")] });
  const settleSession = [...tabsSettle.apps.keys()][0];
  const settleApp = tabsSettle.apps.get(settleSession);
  psSettle.set(settleSession, { fenced: false, draft: { ok: true, hookInstalled: true, dirty: false } });
  let releaseInflight;
  settleApp.agentRunning = new Promise((resolve) => { releaseInflight = resolve; });
  try {
    const settleBegin = await tabsSettle.beginCutover({ operationId: "op-settle-fence", timeoutMs: 30 });
    assert.equal(settleBegin.status, "holding");
    assert.ok(settleBegin.blockers.some((b) => b.kind === "uncaptured_tab"));
    assert.equal(
      psSettle.get(settleSession).fenced,
      true,
      "live page edit fence MUST be installed and confirmed BEFORE settlement wait times out",
    );
    const trackedSettle = settleBegin.liveTabs.find((x) => x.targetId === settleOpen.target_id);
    assert.equal(trackedSettle?.pageFenced, true);
    // Because the page IS confirmed fenced read-only, owner-confirmed uncaptured discard IS allowed.
    await tabsSettle.resolveCutoverItem({
      itemId: `tab:${settleOpen.target_id}`,
      kind: "discarded",
      operationId: "op-settle-fence",
      _authenticatedOwner: "owner-1",
      confirmedBy: "owner-1",
      confirmedItemId: `tab:${settleOpen.target_id}`,
      acknowledgeCaptureFailure: true,
      confirmedReason: "owner accepted discard after confirmed fence",
    });
    assert.equal(tabsSettle.verifyCutover({ operationId: "op-settle-fence" }).ready, true);
  } finally {
    releaseInflight?.();
  }

  // 3. Finding 3b: A Tab whose live page fence could NOT be installed/confirmed MUST refuse
  //    uncaptured discard and MUST keep blocking Verify/shutdown as `unfenced_tab`.
  const { browser: bUnfenced } = fakeCutoverBrowser({
    onSend: ({ method, params }) => {
      if (method === "Runtime.evaluate" && String(params?.expression ?? "").includes("__charioxCutoverFence")) {
        return { result: { value: false } };
      }
      return undefined;
    },
  });
  const tabsUnfenced = new AppTabs(bUnfenced, { cutover: { recoveryDir: join(dir, "rec-unfenced") } });
  const unfOpen = await tabsUnfenced.open({ origin_label: "unfenced-op", installation_id: "inst-unfenced", assets: [asset("index.html", "<p>u</p>")] });
  const unfBegin = await tabsUnfenced.beginCutover({ operationId: "op-unfenced-tab" });
  assert.equal(unfBegin.status, "holding");
  assert.ok(
    unfBegin.blockers.some((b) => b.kind === "unfenced_tab"),
    "Tab that failed live fencing MUST report unfenced_tab blocker",
  );
  await assert.rejects(
    tabsUnfenced.resolveCutoverItem({
      itemId: `tab:${unfOpen.target_id}`,
      kind: "discarded",
      operationId: "op-unfenced-tab",
      _authenticatedOwner: "owner-1",
      confirmedBy: "owner-1",
      confirmedItemId: `tab:${unfOpen.target_id}`,
      acknowledgeCaptureFailure: true,
      confirmedReason: "must not discard still-interactive unfenced tab",
    }),
    /unfenced|read-only page fence/i,
    "discard MUST be rejected while live page fence is not confirmed active",
  );
  const unfVerify = tabsUnfenced.verifyCutover({ operationId: "op-unfenced-tab" });
  assert.equal(unfVerify.ready, false, "unfenced Tab MUST keep blocking shutdown");
  assert.ok(unfVerify.blockers.some((b) => b.kind === "unfenced_tab"));
});

test("Review 6155862687 Finding 1: real Chromium App writing draft to custom IndexedDB is preserved for both live and closed Tabs", async (t) => {
  const chromeBin = [
    process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE,
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/usr/bin/google-chrome",
  ].filter(Boolean).find((p) => {
    try { accessSync(p, fsConstants.X_OK); return true; } catch { return false; }
  });
  if (!chromeBin) {
    t.skip("real Chromium binary not available in test environment");
    return;
  }
  const dir = await mkdtemp(join(tmpdir(), "chariox-r14-idb-"));
  const chromeProfile = join(dir, "profile");
  await mkdir(chromeProfile, { recursive: true });
  const { browser: bridgeBrowser, connection: bridgeConn } = fakeCutoverBrowser();
  const bridgeTabs = new AppTabs(bridgeBrowser, { cutover: { recoveryDir: join(dir, "rec") } });
  await bridgeTabs.open({ origin_label: "custom-idb", installation_id: "inst-custom-idb", assets: [asset("index.html", "<p>x</p>")] });
  const bridgeSrc = bridgeConn.sent.find((m) => m.method === "Page.addScriptToEvaluateOnNewDocument")?.params?.source;
  assert.ok(bridgeSrc);

  const proc = spawn(chromeBin, [
    "--headless=new", "--no-sandbox", "--disable-gpu", "--remote-debugging-port=0",
    "--ignore-certificate-errors", "--no-first-run", "--no-default-browser-check",
    `--user-data-dir=${chromeProfile}`, "about:blank",
  ], { stdio: ["ignore", "pipe", "pipe"] });
  const exited = new Promise((resolve) => proc.once("close", resolve));
  t.after(async () => {
    try { proc.kill("SIGKILL"); } catch {}
    await exited;
    await rm(dir, { recursive: true, force: true });
  });
  let stderr = "";
  const wsUrl = await new Promise((resolve, reject) => {
    const startupTimer = setTimeout(() => reject(new Error(`Chromium DevTools startup timeout: ${stderr}`)), 10_000);
    startupTimer.unref?.();
    proc.stderr.on("data", (chunk) => {
      stderr += chunk.toString();
      const m = /DevTools listening on (ws:\/\/\S+)/.exec(stderr);
      if (m) { clearTimeout(startupTimer); resolve(m[1]); }
    });
  });
  const ws = new WebSocket(wsUrl);
  t.after(() => { try { ws.close(); } catch {} });
  await new Promise((r) => ws.addEventListener("open", r, { once: true }));
  let seq = 0;
  const pending = new Map();
  let navDone;
  const navPromise = new Promise((r) => { navDone = r; });
  let emptyNavDone;
  const emptyNavPromise = new Promise((r) => { emptyNavDone = r; });
  let emptySessionId = null;
  let clearedNavDone;
  const clearedNavPromise = new Promise((r) => { clearedNavDone = r; });
  let clearedSessionId = null;
  let clearedIdbNavDone;
  const clearedIdbNavPromise = new Promise((r) => { clearedIdbNavDone = r; });
  let clearedIdbSessionId = null;
  let standaloneBinNavDone;
  const standaloneBinNavPromise = new Promise((r) => { standaloneBinNavDone = r; });
  let standaloneBinSessionId = null;
  ws.addEventListener("message", (ev) => {
    const msg = JSON.parse(ev.data.toString());
    if (msg.id && pending.has(msg.id)) {
      const p = pending.get(msg.id);
      pending.delete(msg.id);
      p.resolve(msg.result);
    } else if (msg.method === "Fetch.requestPaused") {
      const reqUrl = String(msg.params?.request?.url ?? "");
      const html = reqUrl.startsWith("https://app.empty-ls.invalid/")
        ? `<!doctype html><p>Empty-Key LocalStorage App</p><script>
            window.chariox.view.beforeUpdate(() => {
              localStorage.setItem("", JSON.stringify({ unsavedTitle: "empty-key-only-title" }));
            });
          </script>`
        : reqUrl.startsWith("https://app.cleared-draft.invalid/")
        ? `<!doctype html><p>Cleared-Editor Draft App</p><script>
            window.chariox.view.beforeUpdate(() => {
              localStorage.setItem("editorBody", "");
            });
          </script>`
        : reqUrl.startsWith("https://app.cleared-idb.invalid/")
        ? `<!doctype html><p>Cleared-Editor IDB App</p><script>
            window.chariox.view.beforeUpdate(() => new Promise((resolve, reject) => {
              const req = indexedDB.open("cleared-editor-db", 1);
              req.onupgradeneeded = () => { req.result.createObjectStore("drafts"); };
              req.onerror = () => reject(req.error);
              req.onsuccess = () => {
                const db = req.result;
                const tx = db.transaction("drafts", "readwrite");
                tx.objectStore("drafts").put("", "editorBody");
                // Review 6164152494 Finding 2: custom DB using the EXACT same key prefix as the
                // built-in form store (chariox.form-draft.v1:) with both {} and "" MUST NOT
                // be dropped as a form tombstone or rejected as a corrupt built-in form draft!
                tx.objectStore("drafts").put({}, "chariox.form-draft.v1:/custom-empty-obj");
                tx.objectStore("drafts").put("", "chariox.form-draft.v1:/custom-empty-str");
                tx.oncomplete = () => { db.close(); resolve(); };
                tx.onerror = () => { db.close(); reject(tx.error); };
              };
            }));
          </script>`
        : reqUrl.startsWith("https://app.standalone-bin.invalid/")
        ? `<!doctype html><p>Standalone Binary IDB App</p><script>
            window.chariox.view.beforeUpdate(() => new Promise((resolve, reject) => {
              const req = indexedDB.open("binary-drafts-db", 1);
              req.onupgradeneeded = () => { req.result.createObjectStore("blobs"); };
              req.onerror = () => reject(req.error);
              req.onsuccess = () => {
                const db = req.result;
                const tx = db.transaction("blobs", "readwrite");
                const rawAb = new ArrayBuffer(6);
                new Uint8Array(rawAb).set([1, 2, 3, 4, 5, 6]);
                const dvBacking = new ArrayBuffer(10);
                new Uint8Array(dvBacking).set([11, 22, 33, 44, 55, 66, 77, 88, 99, 110]);
                tx.objectStore("blobs").put(rawAb, "standalone-ab");
                tx.objectStore("blobs").put(new DataView(dvBacking, 2, 4), "standalone-dv");
                tx.oncomplete = () => { db.close(); resolve(); };
                tx.onerror = () => { db.close(); reject(tx.error); };
              };
            }));
          </script>`
        : `<!doctype html><p>Custom IDB App</p><script>
        const writeDb = (name, storeName, fn) => new Promise((resolve, reject) => {
          const req = indexedDB.open(name, 1);
          req.onupgradeneeded = () => { req.result.createObjectStore(storeName); };
          req.onerror = () => reject(req.error);
          req.onsuccess = () => {
            const db = req.result;
            const tx = db.transaction(storeName, "readwrite");
            fn(tx.objectStore(storeName));
            tx.oncomplete = () => { db.close(); resolve(); };
            tx.onerror = () => { db.close(); reject(tx.error); };
          };
        });
        window.chariox.view.beforeUpdate(async () => {
          await writeDb("my-app-drafts", "drafts", (store) => {
            store.put({ title: "Unsaved custom IDB draft", rev: 4 }, "doc-1");
            // Finding 3: nested undefined, NaN, and Map with '', null, undefined keys!
            store.put({ cursor: undefined, amount: NaN }, "nested-vals");
            store.put({ cursor: { __type: "Undefined" }, amount: { __type: "Number", value: "NaN" } }, "plain-nested-tags");
            store.put(new Map([["", "empty-key-val"], [null, "null-key-val"], [undefined, "undef-key-val"]]), "map-rec");
            store.put({ __type: "Map", entries: [["", "empty-key-val"], [null, "null-key-val"], [undefined, "undef-key-val"]] }, "plain-map-tag");
            store.put(Object.assign(["row"], { unsavedTitle: "new title" }), "array-with-prop");
            const sparseArr = [];
            sparseArr[0] = null;
            sparseArr[1] = undefined;
            sparseArr[3] = "tail";
            store.put(sparseArr, "sparse-hole-arr");
            const hugeSparse = [];
            hugeSparse[0] = null;
            hugeSparse[1] = undefined;
            hugeSparse[1000000000] = "far-edge";
            store.put(hugeSparse, "huge-sparse-arr");
            // Review 6162853918 Finding 4: shared object identity within a record (row referenced as Map key)
            const sharedRow = { id: 42, title: "shared-draft" };
            store.put({ row: sharedRow, edits: new Map([[sharedRow, "pending"]]) }, "shared-ref-rec");
            // Review 6163708047 Finding 4: overlapping TypedArray + DataView sharing one backing ArrayBuffer with offsets!
            const sharedBuf = new ArrayBuffer(12);
            new Uint8Array(sharedBuf).set([10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]);
            store.put({
              buf: sharedBuf,
              head: new Uint8Array(sharedBuf, 2, 6),
              tail: new DataView(sharedBuf, 4, 6),
            }, "shared-buf-views");
            store.put(Object.defineProperty({}, "__proto__", { value: "own-proto-draft", enumerable: true }), "proto-only");
            // Finding 2: numeric 1 vs string "num:1" with TWO distinct Blobs in the same store!
            store.put(new Blob(["alpha-num-1-blob"], { type: "text/plain" }), 1);
            store.put(new Blob(["beta-str-num1-blob"], { type: "application/octet-stream" }), "num:1");
          });
          localStorage.setItem("__proto__", JSON.stringify({ unsavedTitle: "proto-ls-title" }));
          // Finding 4: DB and store named "__proto__", plus valid empty-string DB name ""!
          await writeDb("__proto__", "__proto__", (store) => {
            store.put({ note: "proto-db-draft" }, "p1");
          });
          await writeDb("", "s", (store) => {
            store.put({ note: "empty-db-draft" }, "e1");
          });
        });
      </script>`;
      ws.send(JSON.stringify({
        id: ++seq,
        sessionId: msg.sessionId,
        method: "Fetch.fulfillRequest",
        params: {
          requestId: msg.params.requestId,
          responseCode: 200,
          responseHeaders: [{ name: "content-type", value: "text/html; charset=utf-8" }],
          body: Buffer.from(html).toString("base64"),
        },
      }));
    } else if (msg.method === "Page.loadEventFired") {
      if (emptySessionId && msg.sessionId === emptySessionId) emptyNavDone();
      else if (clearedSessionId && msg.sessionId === clearedSessionId) clearedNavDone();
      else if (clearedIdbSessionId && msg.sessionId === clearedIdbSessionId) clearedIdbNavDone();
      else if (standaloneBinSessionId && msg.sessionId === standaloneBinSessionId) standaloneBinNavDone();
      else navDone();
    }
  });
  const send = (method, params = {}, sessionId = undefined) => new Promise((resolve) => {
    const id = ++seq;
    pending.set(id, { resolve });
    ws.send(JSON.stringify(sessionId ? { id, sessionId, method, params } : { id, method, params }));
  });
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
  await send("Page.enable", {}, sessionId);
  await send("Runtime.enable", {}, sessionId);
  await send("Runtime.addBinding", { name: "__charioxAppCall" }, sessionId);
  await send("Page.addScriptToEvaluateOnNewDocument", { source: bridgeSrc }, sessionId);
  await send("Fetch.enable", { patterns: [{ urlPattern: "https://app.custom-idb.invalid/*" }] }, sessionId);
  await send("Page.navigate", { url: "https://app.custom-idb.invalid/" }, sessionId);
  await navPromise;

  // 1. Live Tab capture MUST capture the custom IndexedDB draft written by beforeUpdate!
  const evalRes = await send("Runtime.evaluate", {
    expression: `globalThis.__charioxCutoverProtectOutgoing("cutover", 5000, "op-real-custom-idb")`,
    awaitPromise: true,
    returnByValue: true,
  }, sessionId);
  const capturedLive = evalRes?.result?.value;
  assert.equal(capturedLive?.ok, true, `real Chrome IDB capture failed: ${JSON.stringify(evalRes)}`);
  assert.equal(capturedLive?.dirty, true, "live App writing to custom IndexedDB MUST be captured as dirty");
  const liveDrafts = capturedLive.payload?.indexedDB?.["my-app-drafts"]?.drafts;
  assert.deepEqual(
    liveDrafts?.['str:"doc-1"'],
    { title: "Unsaved custom IDB draft", rev: 4 },
    "live capture MUST preserve exact custom IndexedDB object-store payload under typed string key",
  );
  assert.deepEqual(
    liveDrafts?.['str:"map-rec"'],
    { __type: "Map", entries: [["", "empty-key-val"], [null, "null-key-val"], [{ __type: "Undefined" }, "undef-key-val"]] },
    "live capture MUST distinguish nested '', null, and undefined Map keys",
  );
  assert.deepEqual(
    liveDrafts?.['str:"plain-map-tag"'],
    {
      __type: "Object",
      entries: [
        ["__type", "Map"],
        ["entries", [["", "empty-key-val"], [null, "null-key-val"], [{ __type: "Undefined" }, "undef-key-val"]]],
      ],
    },
    "live capture MUST escape plain objects with __type so they never collide with real Map markers",
  );
  assert.deepEqual(
    liveDrafts?.['str:"nested-vals"'],
    { cursor: { __type: "Undefined" }, amount: { __type: "Number", value: "NaN" } },
    "live capture MUST preserve nested undefined and NaN losslessly",
  );
  assert.deepEqual(
    liveDrafts?.['str:"plain-nested-tags"'],
    {
      cursor: { __type: "Object", entries: [["__type", "Undefined"]] },
      amount: { __type: "Object", entries: [["__type", "Number"], ["value", "NaN"]] },
    },
    "live capture MUST escape plain objects carrying __type: Undefined/Number so they never collide with real undefined/NaN",
  );
  assert.deepEqual(
    liveDrafts?.['str:"proto-only"'],
    { __type: "Object", entries: [["__proto__", "own-proto-draft"]] },
    "live capture MUST preserve sole own '__proto__' property via injective Object marker",
  );
  // Review 6160609906 Finding 1: array with named properties and sparse array holes vs null vs undefined (live)
  const decodedLivePropArr = decodeStructuredRecoveryValue(liveDrafts?.['str:"array-with-prop"']);
  assert.ok(Array.isArray(decodedLivePropArr));
  assert.equal(decodedLivePropArr[0], "row");
  assert.equal(decodedLivePropArr.unsavedTitle, "new title", "live capture MUST preserve named own properties on arrays");
  const decodedLiveSparse = decodeStructuredRecoveryValue(liveDrafts?.['str:"sparse-hole-arr"']);
  assert.ok(Array.isArray(decodedLiveSparse));
  assert.equal(decodedLiveSparse.length, 4);
  assert.equal(Object.prototype.hasOwnProperty.call(decodedLiveSparse, 0), true);
  assert.equal(decodedLiveSparse[0], null);
  assert.equal(Object.prototype.hasOwnProperty.call(decodedLiveSparse, 1), true);
  assert.equal(decodedLiveSparse[1], undefined);
  assert.equal(Object.prototype.hasOwnProperty.call(decodedLiveSparse, 2), false, "live capture MUST preserve array hole distinct from null/undefined");
  assert.equal(decodedLiveSparse[3], "tail");
  // Review 6161356052 Finding 4: huge logical length, few own entries sparse array (live)
  const decodedLiveHuge = decodeStructuredRecoveryValue(liveDrafts?.['str:"huge-sparse-arr"']);
  assert.ok(Array.isArray(decodedLiveHuge));
  assert.equal(decodedLiveHuge.length, 1_000_000_001);
  assert.equal(decodedLiveHuge[0], null);
  assert.equal(decodedLiveHuge[1], undefined);
  assert.equal(Object.prototype.hasOwnProperty.call(decodedLiveHuge, 500_000_000), false);
  assert.equal(decodedLiveHuge[1_000_000_000], "far-edge");
  // Review 6161356052 Finding 1: LocalStorage key "__proto__" MUST survive live capture & outgoing reload JSON
  assert.equal(
    Object.getOwnPropertyDescriptor(capturedLive.payload?.localStorage ?? {}, "__proto__")?.value,
    JSON.stringify({ unsavedTitle: "proto-ls-title" }),
    "live capture MUST preserve LocalStorage draft keyed by '__proto__'",
  );
  // Finding 4: DB and store named "__proto__" plus empty DB name "" MUST survive live capture!
  const protoDb = Object.getOwnPropertyDescriptor(capturedLive.payload?.indexedDB ?? {}, "__proto__")?.value;
  const protoStore = Object.getOwnPropertyDescriptor(protoDb ?? {}, "__proto__")?.value;
  assert.deepEqual(protoStore?.['str:"p1"'], { note: "proto-db-draft" }, "live capture MUST preserve DB and store named '__proto__'");
  assert.deepEqual(capturedLive.payload?.indexedDB?.[""]?.s?.['str:"e1"'], { note: "empty-db-draft" }, "live capture MUST preserve empty-string DB name ''");

  // Round-trip live capture through real outgoing navigation recovery persistence to verify JSON survival of __proto__, '', and Map keys.
  const rtDir = join(dir, "rec-roundtrip");
  const { browser: rtBrowser, pageState: rtPs } = fakeCutoverBrowser();
  const rtTabs = new AppTabs(rtBrowser, { cutover: { recoveryDir: rtDir } });
  const rtOpen = await rtTabs.open({ origin_label: "custom-idb", installation_id: "inst-custom-idb", assets: [asset("index.html", "<p>v1</p>")] });
  const rtSession = [...rtTabs.apps.keys()][0];
  rtPs.set(rtSession, { fenced: false, draft: capturedLive });
  await rtTabs.reload({ target_id: rtOpen.target_id, assets: [asset("index.html", "<p>v2</p>")] });
  const persistedRt = [...rtTabs.cutover.outgoingCopies.values()][0];
  assert.ok(persistedRt?.copyPath, "outgoing navigation MUST persist recovery copy for custom IndexedDB draft");
  const rtEnvelope = JSON.parse(await readFile(persistedRt.copyPath, "utf8"));
  const rtPayload = JSON.parse(Buffer.from(rtEnvelope.payloadBase64, "base64").toString("utf8"));
  const rtDecodedProto = decodeStructuredRecoveryValue(rtPayload.indexedDB["my-app-drafts"].drafts['str:"proto-only"']);
  assert.equal(
    Object.getOwnPropertyDescriptor(rtDecodedProto, "__proto__")?.value,
    "own-proto-draft",
    "outgoing recovery copy JSON MUST preserve own '__proto__' property",
  );
  assert.equal(
    Object.getOwnPropertyDescriptor(rtPayload.localStorage ?? {}, "__proto__")?.value,
    JSON.stringify({ unsavedTitle: "proto-ls-title" }),
    "outgoing recovery copy JSON MUST preserve LocalStorage draft keyed by '__proto__'",
  );
  assert.deepEqual(
    Object.getOwnPropertyDescriptor(
      Object.getOwnPropertyDescriptor(rtPayload.indexedDB, "__proto__")?.value ?? {},
      "__proto__",
    )?.value?.['str:"p1"'],
    { note: "proto-db-draft" },
    "outgoing recovery copy JSON MUST preserve DB and store named '__proto__'",
  );
  assert.deepEqual(
    rtPayload.indexedDB[""]?.s?.['str:"e1"'],
    { note: "empty-db-draft" },
    "outgoing recovery copy JSON MUST preserve empty-string DB name ''",
  );
  assert.deepEqual(
    rtPayload.indexedDB["my-app-drafts"].drafts['str:"map-rec"'],
    { __type: "Map", entries: [["", "empty-key-val"], [null, "null-key-val"], [{ __type: "Undefined" }, "undef-key-val"]] },
  );
  // Review 6162853918 Finding 4: shared object identity preserved across real Chromium live reload copy JSON!
  const rtSharedDecoded = decodeStructuredRecoveryValue(rtPayload.indexedDB["my-app-drafts"].drafts['str:"shared-ref-rec"']);
  assert.ok(rtSharedDecoded?.edits instanceof Map, "reloaded shared-ref-rec MUST decode edits as Map");
  assert.equal(
    rtSharedDecoded.edits.get(rtSharedDecoded.row),
    "pending",
    "reloaded recovery copy MUST preserve shared object identity so edits.get(row) finds 'pending'",
  );
  assert.strictEqual(
    [...rtSharedDecoded.edits.keys()][0],
    rtSharedDecoded.row,
    "Map key and row reference MUST reconstruct to the exact same object instance",
  );
  // Review 6163708047 Finding 4: overlapping Uint8Array + DataView preserve shared ArrayBuffer & offsets across reload!
  const rtViewsDecoded = decodeStructuredRecoveryValue(rtPayload.indexedDB["my-app-drafts"].drafts['str:"shared-buf-views"']);
  assert.ok(rtViewsDecoded?.buf instanceof ArrayBuffer, "buf MUST decode as ArrayBuffer");
  assert.ok(rtViewsDecoded?.head instanceof Uint8Array, "head MUST decode as Uint8Array");
  assert.ok(rtViewsDecoded?.tail instanceof DataView, "tail MUST decode as DataView");
  assert.strictEqual(rtViewsDecoded.head.buffer, rtViewsDecoded.buf, "Uint8Array view MUST share backing ArrayBuffer");
  assert.strictEqual(rtViewsDecoded.tail.buffer, rtViewsDecoded.buf, "DataView MUST share backing ArrayBuffer");
  assert.equal(rtViewsDecoded.head.byteOffset, 2);
  assert.equal(rtViewsDecoded.head.byteLength, 6);
  assert.equal(rtViewsDecoded.tail.byteOffset, 4);
  assert.equal(rtViewsDecoded.tail.byteLength, 6);
  assert.deepEqual([...rtViewsDecoded.head], [30, 40, 50, 60, 70, 80]);
  assert.equal(rtViewsDecoded.tail.getUint8(0), 50);
  // Mutating through head MUST be visible through tail (overlapping slice [4..8])!
  rtViewsDecoded.head[2] = 222;
  assert.equal(rtViewsDecoded.tail.getUint8(0), 222, "overlapping views MUST reflect writes through the shared ArrayBuffer");
  assert.equal(liveDrafts?.["num:1"]?.__type, "Blob", "live capture MUST preserve Blob under numeric key 1");
  assert.equal(
    Buffer.from(liveDrafts?.["num:1"]?.bytesBase64 ?? "", "base64").toString("utf8"),
    "alpha-num-1-blob",
  );
  assert.equal(
    Buffer.from(liveDrafts?.['str:"num:1"']?.bytesBase64 ?? "", "base64").toString("utf8"),
    "beta-str-num1-blob",
  );

  // Review 6161954265 Finding 3: Dedicated real Chromium origin whose ONLY draft lives under
  // the empty LocalStorage key "" (and is indexed in chariox.cutover.draft-keys.v1 as [""]).
  const { targetId: emptyTargetId } = await send("Target.createTarget", { url: "about:blank" });
  const attachedEmpty = await send("Target.attachToTarget", { targetId: emptyTargetId, flatten: true });
  emptySessionId = attachedEmpty.sessionId;
  await send("Page.enable", {}, emptySessionId);
  await send("Runtime.enable", {}, emptySessionId);
  await send("Runtime.addBinding", { name: "__charioxAppCall" }, emptySessionId);
  await send("Page.addScriptToEvaluateOnNewDocument", { source: bridgeSrc }, emptySessionId);
  await send("Fetch.enable", { patterns: [{ urlPattern: "https://app.empty-ls.invalid/*" }] }, emptySessionId);
  await send("Page.navigate", { url: "https://app.empty-ls.invalid/" }, emptySessionId);
  await emptyNavPromise;
  const emptyEval = await send("Runtime.evaluate", {
    expression: `globalThis.__charioxCutoverProtectOutgoing("cutover", 5000, "op-real-empty-ls")`,
    awaitPromise: true,
    returnByValue: true,
  }, emptySessionId);
  const capturedEmptyLive = emptyEval?.result?.value;
  assert.equal(capturedEmptyLive?.ok, true, `real Chrome empty-key capture failed: ${JSON.stringify(emptyEval)}`);
  assert.equal(capturedEmptyLive?.dirty, true, "App whose sole draft is stored under LocalStorage key '' MUST be captured as dirty");
  assert.equal(
    capturedEmptyLive?.payload?.localStorage?.[""],
    JSON.stringify({ unsavedTitle: "empty-key-only-title" }),
    "live capture MUST preserve draft stored under empty LocalStorage key ''",
  );
  // Also run a second live capture pass to prove validating chariox.cutover.draft-keys.v1 = '[""]' succeeds!
  const emptyEval2 = await send("Runtime.evaluate", {
    expression: `globalThis.__charioxCutoverProtectOutgoing("cutover", 5000, "op-real-empty-ls-2")`,
    awaitPromise: true,
    returnByValue: true,
  }, emptySessionId);
  assert.equal(emptyEval2?.result?.value?.ok, true, `second pass validating '[""]' draft index MUST succeed: ${JSON.stringify(emptyEval2)}`);
  assert.equal(emptyEval2?.result?.value?.dirty, true);
  // Persist through real outgoing reload recovery copy JSON and verify "" survives!
  const emptyRtOpen = await rtTabs.open({ origin_label: "empty-ls", installation_id: "inst-empty-ls", assets: [asset("index.html", "<p>v1</p>")] });
  const emptyRtSession = [...rtTabs.apps.entries()].find(([, a]) => a.targetId === emptyRtOpen.target_id)[0];
  rtPs.set(emptyRtSession, { fenced: false, draft: capturedEmptyLive });
  await rtTabs.reload({ target_id: emptyRtOpen.target_id, assets: [asset("index.html", "<p>v2</p>")] });
  const persistedEmpty = [...rtTabs.cutover.outgoingCopies.values()].find((c) => c.installation === "inst-empty-ls");
  assert.ok(persistedEmpty?.copyPath, "outgoing reload MUST persist recovery copy for sole empty-key LocalStorage draft");
  const emptyRtEnvelope = JSON.parse(await readFile(persistedEmpty.copyPath, "utf8"));
  const emptyRtPayload = JSON.parse(Buffer.from(emptyRtEnvelope.payloadBase64, "base64").toString("utf8"));
  assert.equal(
    emptyRtPayload.localStorage?.[""],
    JSON.stringify({ unsavedTitle: "empty-key-only-title" }),
    "outgoing recovery copy JSON MUST preserve draft stored under empty LocalStorage key ''",
  );

  // Review 6163708047 Finding 3: Dedicated real Chromium origin whose beforeUpdate clears an
  // editor by writing an intentional empty string "" to LocalStorage.
  const { targetId: clearedTargetId } = await send("Target.createTarget", { url: "about:blank" });
  const attachedCleared = await send("Target.attachToTarget", { targetId: clearedTargetId, flatten: true });
  clearedSessionId = attachedCleared.sessionId;
  await send("Page.enable", {}, clearedSessionId);
  await send("Runtime.enable", {}, clearedSessionId);
  await send("Runtime.addBinding", { name: "__charioxAppCall" }, clearedSessionId);
  await send("Page.addScriptToEvaluateOnNewDocument", { source: bridgeSrc }, clearedSessionId);
  await send("Fetch.enable", { patterns: [{ urlPattern: "https://app.cleared-draft.invalid/*" }] }, clearedSessionId);
  await send("Page.navigate", { url: "https://app.cleared-draft.invalid/" }, clearedSessionId);
  await clearedNavPromise;
  const clearedEval = await send("Runtime.evaluate", {
    expression: `globalThis.__charioxCutoverProtectOutgoing("cutover", 5000, "op-real-cleared-draft")`,
    awaitPromise: true,
    returnByValue: true,
  }, clearedSessionId);
  const capturedClearedLive = clearedEval?.result?.value;
  assert.equal(capturedClearedLive?.ok, true, `real Chrome cleared-draft capture failed: ${JSON.stringify(clearedEval)}`);
  assert.equal(capturedClearedLive?.dirty, true, "intentional empty-string draft written by beforeUpdate MUST be captured as dirty");
  assert.strictEqual(
    capturedClearedLive?.payload?.localStorage?.editorBody,
    "",
    "live capture MUST preserve intentional empty-string draft value ''",
  );
  const clearedRtOpen = await rtTabs.open({ origin_label: "cleared-draft", installation_id: "inst-cleared-draft", assets: [asset("index.html", "<p>v1</p>")] });
  const clearedRtSession = [...rtTabs.apps.entries()].find(([, a]) => a.targetId === clearedRtOpen.target_id)[0];
  rtPs.set(clearedRtSession, { fenced: false, draft: capturedClearedLive });
  await rtTabs.reload({ target_id: clearedRtOpen.target_id, assets: [asset("index.html", "<p>v2</p>")] });
  const persistedCleared = [...rtTabs.cutover.outgoingCopies.values()].find((c) => c.installation === "inst-cleared-draft");
  assert.ok(persistedCleared?.copyPath, "outgoing reload MUST persist recovery copy for intentional empty-string draft");
  const clearedRtEnvelope = JSON.parse(await readFile(persistedCleared.copyPath, "utf8"));
  const clearedRtPayload = JSON.parse(Buffer.from(clearedRtEnvelope.payloadBase64, "base64").toString("utf8"));
  assert.strictEqual(clearedRtPayload.localStorage?.editorBody, "", "outgoing recovery copy MUST preserve '' draft");

  // Review 6163999406 Finding 3: Dedicated real Chromium origin whose ONLY draft is an
  // intentional empty string "" stored in an App-owned IndexedDB store (`store.put("", "editorBody")`).
  const { targetId: clearedIdbTargetId } = await send("Target.createTarget", { url: "about:blank" });
  const attachedClearedIdb = await send("Target.attachToTarget", { targetId: clearedIdbTargetId, flatten: true });
  clearedIdbSessionId = attachedClearedIdb.sessionId;
  await send("Page.enable", {}, clearedIdbSessionId);
  await send("Runtime.enable", {}, clearedIdbSessionId);
  await send("Runtime.addBinding", { name: "__charioxAppCall" }, clearedIdbSessionId);
  await send("Page.addScriptToEvaluateOnNewDocument", { source: bridgeSrc }, clearedIdbSessionId);
  await send("Fetch.enable", { patterns: [{ urlPattern: "https://app.cleared-idb.invalid/*" }] }, clearedIdbSessionId);
  await send("Page.navigate", { url: "https://app.cleared-idb.invalid/" }, clearedIdbSessionId);
  await clearedIdbNavPromise;
  const clearedIdbEval = await send("Runtime.evaluate", {
    expression: `globalThis.__charioxCutoverProtectOutgoing("cutover", 5000, "op-real-cleared-idb")`,
    awaitPromise: true,
    returnByValue: true,
  }, clearedIdbSessionId);
  const capturedClearedIdbLive = clearedIdbEval?.result?.value;
  assert.equal(capturedClearedIdbLive?.ok, true, `real Chrome cleared-IDB capture failed: ${JSON.stringify(clearedIdbEval)}`);
  assert.equal(capturedClearedIdbLive?.dirty, true, "intentional '' record in App-owned IndexedDB store MUST be captured as dirty");
  assert.strictEqual(
    capturedClearedIdbLive?.payload?.indexedDB?.["cleared-editor-db"]?.drafts?.['str:"editorBody"'],
    "",
    "live IndexedDB capture MUST preserve explicit empty-string draft ''",
  );

  // Review 6163999406 Finding 2: Dedicated real Chromium origin whose ONLY drafts are standalone
  // ArrayBuffer and DataView records stored directly in an App-owned IndexedDB store!
  const { targetId: standaloneBinTargetId } = await send("Target.createTarget", { url: "about:blank" });
  const attachedStandaloneBin = await send("Target.attachToTarget", { targetId: standaloneBinTargetId, flatten: true });
  standaloneBinSessionId = attachedStandaloneBin.sessionId;
  await send("Page.enable", {}, standaloneBinSessionId);
  await send("Runtime.enable", {}, standaloneBinSessionId);
  await send("Runtime.addBinding", { name: "__charioxAppCall" }, standaloneBinSessionId);
  await send("Page.addScriptToEvaluateOnNewDocument", { source: bridgeSrc }, standaloneBinSessionId);
  await send("Fetch.enable", { patterns: [{ urlPattern: "https://app.standalone-bin.invalid/*" }] }, standaloneBinSessionId);
  await send("Page.navigate", { url: "https://app.standalone-bin.invalid/" }, standaloneBinSessionId);
  await standaloneBinNavPromise;
  const standaloneBinEval = await send("Runtime.evaluate", {
    expression: `globalThis.__charioxCutoverProtectOutgoing("cutover", 5000, "op-real-standalone-bin")`,
    awaitPromise: true,
    returnByValue: true,
  }, standaloneBinSessionId);
  const capturedStandaloneBinLive = standaloneBinEval?.result?.value;
  assert.equal(capturedStandaloneBinLive?.ok, true, `real Chrome standalone-bin capture failed: ${JSON.stringify(standaloneBinEval)}`);
  assert.equal(capturedStandaloneBinLive?.dirty, true, "standalone ArrayBuffer/DataView IndexedDB records MUST be captured as dirty");
  const liveStandaloneAb = decodeStructuredRecoveryValue(
    capturedStandaloneBinLive?.payload?.indexedDB?.["binary-drafts-db"]?.blobs?.['str:"standalone-ab"'],
  );
  const liveStandaloneDv = decodeStructuredRecoveryValue(
    capturedStandaloneBinLive?.payload?.indexedDB?.["binary-drafts-db"]?.blobs?.['str:"standalone-dv"'],
  );
  assert.ok(liveStandaloneAb instanceof ArrayBuffer);
  assert.deepEqual([...new Uint8Array(liveStandaloneAb)], [1, 2, 3, 4, 5, 6]);
  assert.ok(liveStandaloneDv instanceof DataView);
  assert.equal(liveStandaloneDv.byteOffset, 2);
  assert.equal(liveStandaloneDv.byteLength, 4);
  assert.deepEqual([...new Uint8Array(liveStandaloneDv.buffer)], [11, 22, 33, 44, 55, 66, 77, 88, 99, 110]);

  // 2. Closed Tab (cold on-disk profile after Chrome exits): readProfileDraftsFromDisk MUST
  //    preserve nested undefined/NaN and Map contents, keep own "__proto__" non-empty, AND
  //    join BlobEntry metadata strictly by raw encoded key bytes so numeric 1 vs string "num:1"
  //    link directly to their own distinct blobs and MIME types!
  await send("Browser.close").catch(() => {});
  ws.close();
  await exited;
  const coldDrafts = await readProfileDraftsFromDisk(chromeProfile);
  const customCold = coldDrafts.find(
    (d) => d.origin === "https://app.custom-idb.invalid" && d.storageKey === "indexeddb:app-custom",
  );
  assert.ok(customCold, `cold profile scan MUST inventory custom IndexedDB draft; found: ${JSON.stringify(coldDrafts)}`);
  const coldPayload = JSON.parse(customCold.payloadBytes.toString("utf8"));
  assert.ok(
    coldPayload.indexedDB.some((rec) => rec.key === 'str:"doc-1"' && rec.value?.title === "Unsaved custom IDB draft" && rec.value?.rev === 4),
    `cold custom IndexedDB payload mismatch: ${JSON.stringify(coldPayload)}`,
  );
  const coldNested = coldPayload.indexedDB.find((rec) => rec.key === 'str:"nested-vals"');
  const coldPlainNested = coldPayload.indexedDB.find((rec) => rec.key === 'str:"plain-nested-tags"');
  assert.deepEqual(
    coldNested?.value,
    { cursor: { __type: "Undefined" }, amount: { __type: "Number", value: "NaN" } },
    `cold recovery MUST preserve nested undefined and NaN losslessly: ${JSON.stringify(coldNested)}`,
  );
  assert.deepEqual(
    coldPlainNested?.value,
    {
      cursor: { __type: "Object", entries: [["__type", "Undefined"]] },
      amount: { __type: "Object", entries: [["__type", "Number"], ["value", "NaN"]] },
    },
    `cold recovery MUST distinguish plain { __type: "Undefined" }/{ __type: "Number" } from real undefined/NaN: ${JSON.stringify(coldPlainNested)}`,
  );
  assert.notEqual(
    JSON.stringify(coldNested.value),
    JSON.stringify(coldPlainNested.value),
    "real undefined/NaN and plain objects with matching __type keys MUST NOT collide in recovery JSON",
  );
  const decodedColdNested = decodeStructuredRecoveryValue(coldNested.value);
  const decodedColdPlainNested = decodeStructuredRecoveryValue(coldPlainNested.value);
  assert.equal(Object.prototype.hasOwnProperty.call(decodedColdNested, "cursor"), true);
  assert.equal(decodedColdNested.cursor, undefined);
  assert.equal(Number.isNaN(decodedColdNested.amount), true);
  assert.deepEqual(decodedColdPlainNested, { cursor: { __type: "Undefined" }, amount: { __type: "Number", value: "NaN" } });

  const coldMap = coldPayload.indexedDB.find((rec) => rec.key === 'str:"map-rec"');
  const coldPlainMapTag = coldPayload.indexedDB.find((rec) => rec.key === 'str:"plain-map-tag"');
  assert.deepEqual(
    coldMap?.value,
    { __type: "Map", entries: [["", "empty-key-val"], [null, "null-key-val"], [{ __type: "Undefined" }, "undef-key-val"]] },
    `cold recovery MUST preserve Map contents with distinct '', null, and undefined keys: ${JSON.stringify(coldMap)}`,
  );
  assert.deepEqual(
    coldPlainMapTag?.value,
    {
      __type: "Object",
      entries: [
        ["__type", "Map"],
        ["entries", [["", "empty-key-val"], [null, "null-key-val"], [{ __type: "Undefined" }, "undef-key-val"]]],
      ],
    },
    `cold recovery MUST escape plain { __type: "Map", entries } so it never collides with a real Map: ${JSON.stringify(coldPlainMapTag)}`,
  );
  assert.notEqual(
    JSON.stringify(coldMap.value),
    JSON.stringify(coldPlainMapTag.value),
    "real Map and plain { __type: 'Map', entries } MUST NOT collide in recovery JSON",
  );
  const decodedColdMap = decodeStructuredRecoveryValue(coldMap.value);
  const decodedColdPlainMap = decodeStructuredRecoveryValue(coldPlainMapTag.value);
  assert.ok(decodedColdMap instanceof Map, "decoded real Map MUST reconstruct as Map instance");
  assert.equal(decodedColdMap.get(""), "empty-key-val");
  assert.equal(decodedColdMap.get(null), "null-key-val");
  assert.equal(decodedColdMap.get(undefined), "undef-key-val");
  assert.equal(decodedColdPlainMap instanceof Map, false, "decoded plain { __type: 'Map' } MUST remain a plain object");
  assert.deepEqual(decodedColdPlainMap, { __type: "Map", entries: [["", "empty-key-val"], [null, "null-key-val"], [undefined, "undef-key-val"]] });

  const coldProtoRec = coldPayload.indexedDB.find((rec) => rec.key === 'str:"proto-only"');
  assert.ok(coldProtoRec, `cold custom IndexedDB MUST preserve sole own '__proto__' record: ${JSON.stringify(coldPayload)}`);
  const decodedColdProto = decodeStructuredRecoveryValue(coldProtoRec.value);
  assert.equal(
    Object.getOwnPropertyDescriptor(decodedColdProto, "__proto__")?.value,
    "own-proto-draft",
    "cold decoder MUST preserve own '__proto__' value without classifying the record as empty",
  );
  // Review 6160609906 Finding 1: closed-profile array named properties and holes vs null vs undefined!
  const coldPropArr = coldPayload.indexedDB.find((rec) => rec.key === 'str:"array-with-prop"');
  assert.ok(coldPropArr, `cold custom IndexedDB MUST preserve array-with-prop: ${JSON.stringify(coldPayload)}`);
  const decodedColdPropArr = decodeStructuredRecoveryValue(coldPropArr.value);
  assert.ok(Array.isArray(decodedColdPropArr));
  assert.equal(decodedColdPropArr.length, 1);
  assert.equal(decodedColdPropArr[0], "row");
  assert.equal(decodedColdPropArr.unsavedTitle, "new title", "cold recovery MUST preserve named own properties on arrays");
  const coldSparseArr = coldPayload.indexedDB.find((rec) => rec.key === 'str:"sparse-hole-arr"');
  assert.ok(coldSparseArr, `cold custom IndexedDB MUST preserve sparse-hole-arr: ${JSON.stringify(coldPayload)}`);
  const decodedColdSparse = decodeStructuredRecoveryValue(coldSparseArr.value);
  assert.ok(Array.isArray(decodedColdSparse));
  assert.equal(decodedColdSparse.length, 4);
  assert.equal(Object.prototype.hasOwnProperty.call(decodedColdSparse, 0), true);
  assert.equal(decodedColdSparse[0], null);
  assert.equal(Object.prototype.hasOwnProperty.call(decodedColdSparse, 1), true);
  assert.equal(decodedColdSparse[1], undefined);
  assert.equal(Object.prototype.hasOwnProperty.call(decodedColdSparse, 2), false, "cold recovery MUST preserve array hole distinct from null and undefined");
  assert.equal(decodedColdSparse[3], "tail");
  // Review 6161356052 Finding 4: huge logical length, few own entries sparse array (closed profile)
  const coldHugeSparse = coldPayload.indexedDB.find((rec) => rec.key === 'str:"huge-sparse-arr"');
  assert.ok(coldHugeSparse, `cold custom IndexedDB MUST preserve huge-sparse-arr in O(ownKeys) time: ${JSON.stringify(coldPayload)}`);
  const decodedColdHuge = decodeStructuredRecoveryValue(coldHugeSparse.value);
  assert.ok(Array.isArray(decodedColdHuge));
  assert.equal(decodedColdHuge.length, 1_000_000_001);
  assert.equal(decodedColdHuge[0], null);
  assert.equal(decodedColdHuge[1], undefined);
  assert.equal(Object.prototype.hasOwnProperty.call(decodedColdHuge, 500_000_000), false);
  assert.equal(decodedColdHuge[1_000_000_000], "far-edge");
  // Review 6162853918 Finding 4: closed-profile V8 kObjectReference (0x5e) preserves shared row identity!
  const coldSharedRec = coldPayload.indexedDB.find((rec) => rec.key === 'str:"shared-ref-rec"');
  assert.ok(coldSharedRec, `cold custom IndexedDB MUST preserve shared-ref-rec: ${JSON.stringify(coldPayload)}`);
  const decodedColdShared = decodeStructuredRecoveryValue(coldSharedRec.value);
  assert.ok(decodedColdShared?.edits instanceof Map);
  assert.equal(
    decodedColdShared.edits.get(decodedColdShared.row),
    "pending",
    "cold recovery MUST preserve shared object identity so edits.get(row) finds 'pending'",
  );
  assert.strictEqual(
    [...decodedColdShared.edits.keys()][0],
    decodedColdShared.row,
    "cold recovery Map key and row reference MUST reconstruct to the exact same object instance",
  );
  // Review 6163708047 Finding 4: closed-profile V8 ArrayBuffer + ArrayBufferView preserves buffer identity & offsets!
  const coldViewsRec = coldPayload.indexedDB.find((rec) => rec.key === 'str:"shared-buf-views"');
  assert.ok(coldViewsRec, `cold custom IndexedDB MUST preserve shared-buf-views: ${JSON.stringify(coldPayload)}`);
  const decodedColdViews = decodeStructuredRecoveryValue(coldViewsRec.value);
  assert.ok(decodedColdViews?.buf instanceof ArrayBuffer);
  assert.ok(decodedColdViews?.head instanceof Uint8Array);
  assert.ok(decodedColdViews?.tail instanceof DataView);
  assert.strictEqual(decodedColdViews.head.buffer, decodedColdViews.buf);
  assert.strictEqual(decodedColdViews.tail.buffer, decodedColdViews.buf);
  assert.equal(decodedColdViews.head.byteOffset, 2);
  assert.equal(decodedColdViews.head.byteLength, 6);
  assert.equal(decodedColdViews.tail.byteOffset, 4);
  assert.equal(decodedColdViews.tail.byteLength, 6);
  assert.deepEqual([...decodedColdViews.head], [30, 40, 50, 60, 70, 80]);
  assert.equal(decodedColdViews.tail.getUint8(0), 50);
  // Review 6161356052 Finding 1: closed-profile LocalStorage key "__proto__" MUST be inventoried!
  const coldProtoLs = coldDrafts.find(
    (d) => d.origin === "https://app.custom-idb.invalid" && d.storageKey === "__proto__",
  );
  assert.ok(coldProtoLs, `cold profile scan MUST inventory LocalStorage draft keyed by '__proto__'; found: ${JSON.stringify(coldDrafts.map((d) => [d.origin, d.storageKey]))}`);
  const coldProtoLsPayload = JSON.parse(coldProtoLs.payloadBytes.toString("utf8"));
  assert.equal(
    Object.getOwnPropertyDescriptor(coldProtoLsPayload, "__proto__")?.value,
    JSON.stringify({ unsavedTitle: "proto-ls-title" }),
    "cold LocalStorage recovery JSON MUST preserve value keyed by '__proto__'",
  );
  // Review 6161954265 Finding 3: closed-profile sole empty LocalStorage key "" MUST be inventoried
  // AND its '[""]' chariox.cutover.draft-keys.v1 index MUST validate cleanly!
  const coldEmptyLs = coldDrafts.find(
    (d) => d.origin === "https://app.empty-ls.invalid" && d.storageKey === "",
  );
  assert.ok(
    coldEmptyLs,
    `cold profile scan MUST inventory sole LocalStorage draft keyed by ''; found: ${JSON.stringify(coldDrafts.map((d) => [d.origin, d.storageKey]))}`,
  );
  const coldEmptyLsPayload = JSON.parse(coldEmptyLs.payloadBytes.toString("utf8"));
  assert.equal(
    coldEmptyLsPayload[""],
    JSON.stringify({ unsavedTitle: "empty-key-only-title" }),
    "cold LocalStorage recovery JSON MUST preserve value keyed by ''",
  );
  // Review 6163708047 Finding 3: closed-profile intentional empty-string draft "" MUST be inventoried!
  const coldClearedLs = coldDrafts.find(
    (d) => d.origin === "https://app.cleared-draft.invalid" && d.storageKey === "editorBody",
  );
  assert.ok(
    coldClearedLs,
    `cold profile scan MUST inventory intentional empty-string draft; found: ${JSON.stringify(coldDrafts.map((d) => [d.origin, d.storageKey]))}`,
  );
  const coldClearedPayload = JSON.parse(coldClearedLs.payloadBytes.toString("utf8"));
  assert.strictEqual(coldClearedPayload.editorBody, "", "cold LocalStorage recovery JSON MUST preserve '' value");

  // Review 6163999406 Finding 3: closed-profile App-owned IndexedDB record with explicit '' MUST be inventoried!
  const coldClearedIdb = coldDrafts.find(
    (d) => d.origin === "https://app.cleared-idb.invalid" && d.storageKey === "indexeddb:app-custom",
  );
  assert.ok(
    coldClearedIdb,
    `cold profile scan MUST inventory explicit '' record in App-owned IndexedDB store; found: ${JSON.stringify(coldDrafts.map((d) => [d.origin, d.storageKey]))}`,
  );
  const coldClearedIdbPayload = JSON.parse(coldClearedIdb.payloadBytes.toString("utf8"));
  const coldClearedIdbRec = coldClearedIdbPayload.indexedDB.find((rec) => rec.key === 'str:"editorBody"');
  assert.ok(coldClearedIdbRec, `cold IndexedDB payload missing editorBody record: ${JSON.stringify(coldClearedIdbPayload)}`);
  assert.strictEqual(coldClearedIdbRec.value, "", "cold App-owned IndexedDB recovery MUST preserve explicit '' value");
  // Review 6164152494 Finding 2: custom store records sharing the built-in `chariox.form-draft.v1:`
  // key prefix MUST be classified as App-owned (preserving both `{}` and `""`), NEVER as built-in tombstones!
  const coldCustomPrefixObj = coldClearedIdbPayload.indexedDB.find((rec) => rec.key === 'str:"chariox.form-draft.v1:/custom-empty-obj"');
  const coldCustomPrefixStr = coldClearedIdbPayload.indexedDB.find((rec) => rec.key === 'str:"chariox.form-draft.v1:/custom-empty-str"');
  assert.deepEqual(coldCustomPrefixObj?.value, {}, "custom store '{}' under chariox.form-draft.v1:* MUST NOT be skipped as a built-in form tombstone");
  assert.strictEqual(coldCustomPrefixStr?.value, "", "custom store '' under chariox.form-draft.v1:* MUST be preserved without failing profile scan");

  // Review 6163999406 Finding 2: closed-profile standalone ArrayBuffer & DataView records in App-owned
  // IndexedDB store MUST be inventoried with full backing bytes and offsets preserved!
  const coldStandaloneBin = coldDrafts.find(
    (d) => d.origin === "https://app.standalone-bin.invalid" && d.storageKey === "indexeddb:app-custom",
  );
  assert.ok(
    coldStandaloneBin,
    `cold profile scan MUST inventory standalone ArrayBuffer/DataView IndexedDB records; found: ${JSON.stringify(coldDrafts.map((d) => [d.origin, d.storageKey]))}`,
  );
  const coldStandalonePayload = JSON.parse(coldStandaloneBin.payloadBytes.toString("utf8"));
  const coldAbRec = coldStandalonePayload.indexedDB.find((rec) => rec.key === 'str:"standalone-ab"');
  const coldDvRec = coldStandalonePayload.indexedDB.find((rec) => rec.key === 'str:"standalone-dv"');
  assert.ok(coldAbRec, `cold IndexedDB missing standalone ArrayBuffer record: ${JSON.stringify(coldStandalonePayload)}`);
  assert.ok(coldDvRec, `cold IndexedDB missing standalone DataView record: ${JSON.stringify(coldStandalonePayload)}`);
  const decodedColdAb = decodeStructuredRecoveryValue(coldAbRec.value);
  const decodedColdDv = decodeStructuredRecoveryValue(coldDvRec.value);
  assert.ok(decodedColdAb instanceof ArrayBuffer, "standalone ArrayBuffer MUST decode as ArrayBuffer");
  assert.deepEqual([...new Uint8Array(decodedColdAb)], [1, 2, 3, 4, 5, 6]);
  assert.ok(decodedColdDv instanceof DataView, "standalone DataView MUST decode as DataView");
  assert.equal(decodedColdDv.byteOffset, 2, "standalone DataView MUST preserve byteOffset");
  assert.equal(decodedColdDv.byteLength, 4, "standalone DataView MUST preserve byteLength");
  assert.equal(decodedColdDv.getUint8(0), 33);
  assert.equal(decodedColdDv.getUint8(3), 66);
  assert.deepEqual(
    [...new Uint8Array(decodedColdDv.buffer)],
    [11, 22, 33, 44, 55, 66, 77, 88, 99, 110],
    "standalone DataView MUST preserve full backing ArrayBuffer bytes",
  );

  // Review 6163708047 Finding 2 & Review 6163999406 Finding 1: A save receipt matching only a nested
  // `content` field OR a formatless generic `{ workbook, version }` record with a changed sibling
  // MUST NOT mark the draft as Saved! Workbook-only projection is strictly bound to Univer's
  // `chariox.univer.draft*` key + `save_workbook` committing `{ format: "chariox-univer-workbook", version: 1, workbook }`.
  const { browser: bSib, pageState: psSib } = fakeCutoverBrowser();
  const tabsSib = new AppTabs(bSib, { cutover: { recoveryDir: join(dir, "rec-sibling") } });
  const sibOpen = await tabsSib.open({ origin_label: "sib-app", installation_id: "inst-sib", assets: [asset("index.html", "<p>s</p>")] });
  const sibSession = [...tabsSib.apps.keys()][0];
  psSib.set(sibSession, {
    fenced: false,
    draft: {
      ok: true,
      hookInstalled: true,
      dirty: true,
      entityId: "chariox.draft.sib",
      storageKey: "chariox.draft.sib",
      payload: {
        localStorage: {
          "chariox.draft.sib": JSON.stringify({ content: "unchanged", title: "new unsaved title" }),
        },
        formDrafts: {},
      },
    },
  });
  // Record committed save with the SAME `content` but OLD `title` (and another with raw `"unchanged"`).
  const oldTitleReceipt = tabsSib.cutover.recordCommittedSave({
    targetId: sibOpen.target_id,
    origin: "https://app.sib-app.invalid",
    installation: "inst-sib",
    callId: "c-sib-old",
    method: "save_document",
    params: { id: "doc-sib", content: "unchanged", title: "old title" },
    committedBytes: Buffer.from(JSON.stringify({ content: "unchanged", title: "old title" }), "utf8"),
    savedRevision: "3",
  });
  const rawContentReceipt = tabsSib.cutover.recordCommittedSave({
    targetId: sibOpen.target_id,
    origin: "https://app.sib-app.invalid",
    installation: "inst-sib",
    callId: "c-sib-raw",
    method: "save_document",
    params: { id: "doc-sib", content: "unchanged" },
    committedBytes: Buffer.from("unchanged", "utf8"),
    savedRevision: "4",
  });
  const sibBegin = await tabsSib.beginCutover({ operationId: "op-sib-whole-record" });
  assert.equal(sibBegin.status, "holding");
  const sibBlocker = sibBegin.blockers.find((b) => b.kind === "dirty_tab");
  assert.ok(sibBlocker);
  for (const rec of [oldTitleReceipt, rawContentReceipt]) {
    await assert.rejects(
      tabsSib.resolveCutoverItem({
        itemId: sibBlocker.itemId,
        kind: "saved",
        sha256: sibBlocker.sha256,
        savedRevision: rec.savedRevision,
        saveReceiptId: rec.saveReceiptId,
      }),
      /app_cutover_save_unverified|does not match/i,
      `matching only 'content' MUST NOT attest changed sibling 'title' (receipt=${rec.saveReceiptId})`,
    );
  }
  // Formatless generic record with `{ workbook: { cells: [] }, version: "unsaved label" }` MUST NOT
  // match a receipt with `{ workbook: { cells: [] }, version: "old label" }` (even on save_workbook)
  // OR a Univer-formatted `save_workbook` receipt when stored under a non-Univer draft key!
  const { browser: bWbGen, pageState: psWbGen } = fakeCutoverBrowser();
  const tabsWbGen = new AppTabs(bWbGen, { cutover: { recoveryDir: join(dir, "rec-wb-generic") } });
  const wbGenOpen = await tabsWbGen.open({ origin_label: "wb-gen", installation_id: "inst-wb-gen", assets: [asset("index.html", "<p>w</p>")] });
  const wbGenSession = [...tabsWbGen.apps.keys()][0];
  psWbGen.set(wbGenSession, {
    fenced: false,
    draft: {
      ok: true,
      hookInstalled: true,
      dirty: true,
      entityId: "my.generic.draft",
      storageKey: "my.generic.draft",
      payload: {
        localStorage: {
          "my.generic.draft": JSON.stringify({ workbook: { cells: [] }, version: "unsaved label" }),
        },
        formDrafts: {},
      },
    },
  });
  const wbOldVerReceipt = tabsWbGen.cutover.recordCommittedSave({
    targetId: wbGenOpen.target_id,
    origin: "https://app.wb-gen.invalid",
    installation: "inst-wb-gen",
    callId: "c-wb-old-ver",
    method: "save_workbook",
    params: { name: "generic.json" },
    committedBytes: Buffer.from(JSON.stringify({ workbook: { cells: [] }, version: "old label" }), "utf8"),
    savedRevision: "5",
  });
  const wbUniverFmtReceipt = tabsWbGen.cutover.recordCommittedSave({
    targetId: wbGenOpen.target_id,
    origin: "https://app.wb-gen.invalid",
    installation: "inst-wb-gen",
    callId: "c-wb-univer-fmt",
    method: "save_workbook",
    params: { name: "sheet.univer.json" },
    committedBytes: Buffer.from(JSON.stringify({ format: "chariox-univer-workbook", version: 1, workbook: { cells: [] } }), "utf8"),
    savedRevision: "6",
  });
  const wbGenBegin = await tabsWbGen.beginCutover({ operationId: "op-wb-generic-formatless" });
  assert.equal(wbGenBegin.status, "holding", "formatless generic workbook draft with changed sibling MUST NOT auto-clear as Saved");
  const wbGenBlocker = wbGenBegin.blockers.find((b) => b.kind === "dirty_tab");
  assert.ok(wbGenBlocker);
  for (const rec of [wbOldVerReceipt, wbUniverFmtReceipt]) {
    await assert.rejects(
      tabsWbGen.resolveCutoverItem({
        itemId: wbGenBlocker.itemId,
        kind: "saved",
        sha256: wbGenBlocker.sha256,
        savedRevision: rec.savedRevision,
        saveReceiptId: rec.saveReceiptId,
      }),
      /app_cutover_save_unverified|does not match/i,
      `formatless generic { workbook, version } draft MUST NOT match receipt ${rec.saveReceiptId}`,
    );
  }
  // Review 6164152494 Finding 3: Lossless 64-bit integer save proof — two distinct 64-bit IDs
  // that both round to 9007199254740992 in JS Number (9007199254740993 vs 9007199254740992)
  // MUST NOT share a canonical digest or mark the newer draft Saved!
  const { browser: bInt64, pageState: psInt64 } = fakeCutoverBrowser();
  const tabsInt64 = new AppTabs(bInt64, { cutover: { recoveryDir: join(dir, "rec-int64") } });
  const int64Open = await tabsInt64.open({ origin_label: "int64-app", installation_id: "inst-int64", assets: [asset("index.html", "<p>i</p>")] });
  const int64Session = [...tabsInt64.apps.keys()][0];
  psInt64.set(int64Session, {
    fenced: false,
    draft: {
      ok: true,
      hookInstalled: true,
      dirty: true,
      entityId: "chariox.draft.int64",
      storageKey: "chariox.draft.int64",
      payload: {
        localStorage: {
          "chariox.draft.int64": '{"recordId":9007199254740993,"note":"v2"}',
        },
        formDrafts: {},
      },
    },
  });
  const roundedSaveReceipt = tabsInt64.cutover.recordCommittedSave({
    targetId: int64Open.target_id,
    origin: "https://app.int64-app.invalid",
    installation: "inst-int64",
    callId: "c-int64-old",
    method: "save_document",
    params: { id: "doc-int64" },
    committedBytes: Buffer.from('{"note":"v2","recordId":9007199254740992}', "utf8"),
    savedRevision: "1",
  });
  const int64Begin = await tabsInt64.beginCutover({ operationId: "op-int64-lossless" });
  assert.equal(int64Begin.status, "holding", "64-bit ID 9007199254740993 MUST NOT auto-clear against 9007199254740992");
  const int64Blocker = int64Begin.blockers.find((b) => b.kind === "dirty_tab");
  assert.ok(int64Blocker);
  await assert.rejects(
    tabsInt64.resolveCutoverItem({
      itemId: int64Blocker.itemId,
      kind: "saved",
      sha256: int64Blocker.sha256,
      savedRevision: roundedSaveReceipt.savedRevision,
      saveReceiptId: roundedSaveReceipt.saveReceiptId,
    }),
    /app_cutover_save_unverified|does not match/i,
    "save receipt for 9007199254740992 MUST NOT mark 9007199254740993 Saved",
  );
  // Conversely, a save receipt with the exact same 64-bit integer 9007199254740993 (different key order/spacing) DOES match!
  const exactInt64Receipt = tabsInt64.cutover.recordCommittedSave({
    targetId: int64Open.target_id,
    origin: "https://app.int64-app.invalid",
    installation: "inst-int64",
    callId: "c-int64-exact",
    method: "save_document",
    params: { id: "doc-int64" },
    committedBytes: Buffer.from('{ "note": "v2", "recordId": 9007199254740993 }', "utf8"),
    savedRevision: "2",
  });
  const resolvedInt64 = await tabsInt64.resolveCutoverItem({
    itemId: int64Blocker.itemId,
    kind: "saved",
    sha256: int64Blocker.sha256,
    savedRevision: exactInt64Receipt.savedRevision,
    saveReceiptId: exactInt64Receipt.saveReceiptId,
  });
  assert.equal(resolvedInt64.kind, "saved");

  // Review 6160609906 Finding 2: Browser save receipt takes operation-level `params.id`
  // BEFORE nested JSON content (`{"documentId":"copy-B"}`), matching Rust watermark precedence!
  const targetRec = rtTabs.cutover.recordCommittedSave({
    targetId: rtOpen.target_id,
    origin: "https://app.custom-idb.invalid",
    installation: "inst-custom-idb",
    callId: "c-target-prec",
    method: "save_document",
    params: { id: "doc-A", content: JSON.stringify({ documentId: "copy-B" }) },
    committedBytes: Buffer.from(JSON.stringify({ documentId: "copy-B" }), "utf8"),
    savedRevision: "4",
  });
  assert.equal(
    targetRec?.documentKey,
    "document:doc-A",
    "operation-level params.id MUST take precedence over nested content documentId",
  );
  const coldBlobNum1 = coldPayload.indexedDB.find((rec) => rec.key === "num:1");
  const coldBlobStrNum1 = coldPayload.indexedDB.find((rec) => rec.key === 'str:"num:1"');
  assert.ok(coldBlobNum1?.externalObjects?.length === 1, `numeric key 1 MUST carry linked externalObject metadata: ${JSON.stringify(coldBlobNum1)}`);
  assert.ok(coldBlobStrNum1?.externalObjects?.length === 1, `string key "num:1" MUST carry linked externalObject metadata: ${JSON.stringify(coldBlobStrNum1)}`);
  assert.equal(coldBlobNum1.externalObjects[0].mimeType, "text/plain");
  assert.equal(
    Buffer.from(coldBlobNum1.externalObjects[0].bytesBase64, "base64").toString("utf8"),
    "alpha-num-1-blob",
    "numeric key 1 MUST link directly to alpha-num-1-blob without colliding with string 'num:1'",
  );
  assert.equal(coldBlobStrNum1.externalObjects[0].mimeType, "application/octet-stream");
  assert.equal(
    Buffer.from(coldBlobStrNum1.externalObjects[0].bytesBase64, "base64").toString("utf8"),
    "beta-str-num1-blob",
    "string key 'num:1' MUST link directly to beta-str-num1-blob without colliding with numeric 1",
  );
  // Single authoritative lossless representation: decoded records MUST NOT duplicate rawBase64.
  assert.equal(coldNested.rawBase64, undefined, "decoded cold IDB record MUST NOT duplicate rawBase64 alongside lossless value");
  assert.equal(coldMap.rawBase64, undefined, "decoded cold IDB Map record MUST NOT duplicate rawBase64 alongside lossless value");

  // 2b. Review 6158820845 Finding 3: A closed App with a 900 KiB plain-string IndexedDB draft
  //     fits well inside the 2 MiB recovery payload limit when stored as ONE lossless
  //     representation; Begin MUST create a resolvable profile_draft item (NOT unreadable_profile)!
  const largeProfile = join(dir, "chrome-profile-900k");
  await mkdir(largeProfile, { recursive: true });
  const largeChrome = spawn(chromeBin, [
    `--user-data-dir=${largeProfile}`,
    "--headless=new",
    "--remote-debugging-port=0",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-gpu",
    "--ignore-certificate-errors",
    `--host-resolver-rules=MAP app.large-idb.invalid 127.0.0.1`,
    "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe"] });
  const largeExited = new Promise((resolve) => largeChrome.once("exit", resolve));
  let largeWsUrl = null;
  await new Promise((resolve, reject) => {
    let stderr = "";
    const timer = setTimeout(() => reject(new Error(`Chrome 900k startup timeout: ${stderr}`)), 15_000);
    largeChrome.stderr.on("data", (chunk) => {
      stderr += chunk.toString("utf8");
      const m = /DevTools listening on (ws:\/\/\S+)/.exec(stderr);
      if (m) {
        clearTimeout(timer);
        largeWsUrl = m[1];
        resolve();
      }
    });
  });
  const largeWs = new WebSocket(largeWsUrl);
  await new Promise((resolve, reject) => {
    largeWs.addEventListener("open", resolve, { once: true });
    largeWs.addEventListener("error", reject, { once: true });
  });
  let largeNextId = 1;
  const largePending = new Map();
  largeWs.addEventListener("message", (ev) => {
    const msg = JSON.parse(String(ev.data));
    if (msg.id && largePending.has(msg.id)) {
      const { resolve, reject } = largePending.get(msg.id);
      largePending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message));
      else resolve(msg.result);
    }
  });
  const largeSend = (method, params = {}, sessionId = undefined) => new Promise((resolve, reject) => {
    const id = largeNextId++;
    largePending.set(id, { resolve, reject });
    const req = { id, method, params };
    if (sessionId) req.sessionId = sessionId;
    largeWs.send(JSON.stringify(req));
  });
  const largeTargets = await largeSend("Target.getTargets");
  const largePageTarget = largeTargets.targetInfos.find((ti) => ti.type === "page");
  const { sessionId: largeSid } = await largeSend("Target.attachToTarget", { targetId: largePageTarget.targetId, flatten: true });
  await largeSend("Page.enable", {}, largeSid);
  await largeSend("Fetch.enable", { patterns: [{ urlPattern: "https://app.large-idb.invalid/*" }] }, largeSid);
  largeWs.addEventListener("message", async (ev) => {
    const msg = JSON.parse(String(ev.data));
    if (msg.method === "Fetch.requestPaused" && msg.sessionId === largeSid) {
      await largeSend("Fetch.fulfillRequest", {
        requestId: msg.params.requestId,
        responseCode: 200,
        responseHeaders: [{ name: "Content-Type", value: "text/html; charset=utf-8" }],
        body: Buffer.from("<!doctype html><p>900k</p>").toString("base64"),
      }, largeSid).catch(() => {});
    }
  });
  await largeSend("Page.navigate", { url: "https://app.large-idb.invalid/" }, largeSid);
  await new Promise((r) => setTimeout(r, 400));
  const largeWrite = await largeSend("Runtime.evaluate", {
    expression: `(async () => {
      const db = await new Promise((res, rej) => {
        const req = indexedDB.open("large-app-drafts", 1);
        req.onupgradeneeded = () => req.result.createObjectStore("drafts");
        req.onsuccess = () => res(req.result);
        req.onerror = () => rej(req.error);
      });
      await new Promise((res, rej) => {
        const tx = db.transaction("drafts", "readwrite");
        tx.objectStore("drafts").put("S".repeat(900 * 1024), "big-doc");
        tx.oncomplete = () => res();
        tx.onerror = () => rej(tx.error);
      });
      db.close();
      return "ok";
    })()`,
    awaitPromise: true,
    returnByValue: true,
  }, largeSid);
  assert.equal(largeWrite.result?.value, "ok");
  await largeSend("Browser.close").catch(() => {});
  largeWs.close();
  await largeExited;

  const { browser: bLarge } = fakeCutoverBrowser();
  const tabsLarge = new AppTabs(bLarge, { cutover: { recoveryDir: join(dir, "rec-900k") } });
  const largeBegin = await tabsLarge.beginCutover({
    operationId: "op-900k-cold",
    profileDir: largeProfile,
  });
  assert.equal(largeBegin.status, "holding");
  assert.equal(
    largeBegin.blockers.some((b) => b.kind === "unreadable_profile"),
    false,
    `900 KiB closed-profile draft MUST NOT trip unreadable_profile: ${JSON.stringify(largeBegin.blockers)}`,
  );
  const largeVerify = tabsLarge.verifyCutover({ operationId: "op-900k-cold" });
  assert.equal(largeVerify.ready, false);
  assert.equal(largeVerify.blockers.some((b) => b.kind === "unreadable_profile"), false);
  const largeDraftBlocker = largeBegin.blockers.find((b) => b.kind === "profile_draft");
  assert.ok(largeDraftBlocker, `900 KiB closed-profile draft MUST produce a resolvable profile_draft blocker: ${JSON.stringify(largeBegin.blockers)}`);
  const largeCopyRaw = JSON.parse(await readFile(largeDraftBlocker.copyPath, "utf8"));
  const largePayloadObj = JSON.parse(Buffer.from(largeCopyRaw.payloadBase64, "base64").toString("utf8"));
  const bigRec = largePayloadObj.indexedDB.find((rec) => rec.key === 'str:"big-doc"');
  assert.equal(bigRec?.value?.length, 900 * 1024, "900 KiB plain-string cold draft MUST roundtrip losslessly");
  assert.equal(bigRec?.rawBase64, undefined, "decoded 900 KiB cold draft MUST NOT carry duplicate rawBase64");

  // 2c. Review 6158820845 Finding 2: Bounded-concurrent live Tab capture in Begin lets
  //     7 slow-but-healthy App Tabs (each taking 350ms inside capture) finish in ~1 batch
  //     instead of serializing past Setup's RPC deadline!
  const { browser: bMany, connection: cMany, pageState: psMany } = fakeCutoverBrowser();
  const origSend = cMany.send.bind(cMany);
  cMany.send = async (method, params, sessionId) => {
    if (
      method === "Runtime.evaluate"
      && typeof params?.expression === "string"
      && params.expression.includes("__charioxCutoverCapture")
    ) {
      await new Promise((r) => setTimeout(r, 350));
    }
    return origSend(method, params, sessionId);
  };
  const tabsMany = new AppTabs(bMany, { cutover: { recoveryDir: join(dir, "rec-7-tabs") } });
  for (let i = 0; i < 7; i += 1) {
    await tabsMany.open({
      origin_label: `slow-app-${i}`,
      installation_id: `inst-slow-${i}`,
      assets: [asset("index.html", `<p>slow-${i}</p>`)],
    });
  }
  let tabIdx = 0;
  for (const [sid] of tabsMany.apps.entries()) {
    psMany.set(sid, {
      fenced: false,
      draft: {
        ok: true,
        hookInstalled: true,
        dirty: true,
        entityId: `doc-${tabIdx}`,
        payload: { localStorage: { "chariox.draft.v1": JSON.stringify({ documentId: `doc-${tabIdx}`, text: `edit-${tabIdx}` }) } },
      },
    });
    tabIdx += 1;
  }
  const manyStart = Date.now();
  const manyBegin = await tabsMany.beginCutover({ operationId: "op-7-slow-tabs" });
  const manyElapsed = Date.now() - manyStart;
  assert.equal(manyBegin.blockers.filter((b) => b.kind === "dirty_tab").length, 7, "all 7 healthy slow Tabs MUST be captured");
  assert.ok(
    manyElapsed < 1600,
    `7 healthy slow Tabs (350ms each) MUST capture concurrently (<1600ms), took ${manyElapsed}ms`,
  );

  // 3. Review 6156137868 Finding 2: Mixed outgoing copy containing BOTH a LocalStorage workbook
  //    draft AND custom IndexedDB edits MUST NOT be marked Saved by a workbook-only save!
  const { browser: bMix, connection: cMix, pageState: psMix } = fakeCutoverBrowser();
  const tabsMix = new AppTabs(bMix, { cutover: { recoveryDir: join(dir, "rec-mixed") } });
  const mixOpen = await tabsMix.open({
    origin_label: "mixed-univer",
    installation_id: "inst-mixed-univer",
    assets: [asset("index.html", "<p>v1</p>")],
  });
  const mixSession = [...tabsMix.apps.keys()][0];
  const mixWb = { id: "wb-mix-1", name: "Mixed Budget", sheets: { s1: { cellData: { 0: { 0: { v: 99 } } } } } };
  psMix.set(mixSession, {
    fenced: false,
    draft: {
      ok: true,
      hookInstalled: true,
      dirty: true,
      entityId: "chariox.univer.draft",
      storageKey: "chariox.univer.draft",
      payload: {
        localStorage: { "chariox.univer.draft": JSON.stringify({ baseVersion: 1, workbook: mixWb }) },
        formDrafts: {},
        indexedDB: { "my-app-drafts": { drafts: { 'str:"note-1"': { text: "unsaved IDB note" } } } },
      },
    },
  });
  // Trigger a changed-assets reload so the mixed draft is persisted as an outgoing recovery copy!
  await tabsMix.reload({ target_id: mixOpen.target_id, assets: [asset("index.html", "<p>v2</p>")] });
  psMix.set(mixSession, { fenced: false, draft: { ok: true, hookInstalled: true, dirty: false } });
  // Now commit a workbook-only save matching the LocalStorage workbook bytes!
  const mixText = JSON.stringify(mixWb);
  await cMix.emit({
    method: "Runtime.bindingCalled",
    sessionId: mixSession,
    params: { name: "__charioxAppCall", payload: JSON.stringify({ id: "mw-1", method: "write_file", params: { name: "save-mix.univer.json", text: mixText, offset: 0, final: true, offer: false } }) },
  });
  await tabsMix.takeCalls();
  await tabsMix.respond({ target_id: mixOpen.target_id, call_id: "mw-1", result: { written: mixText.length } });
  await cMix.emit({
    method: "Runtime.bindingCalled",
    sessionId: mixSession,
    params: { name: "__charioxAppCall", payload: JSON.stringify({ id: "ms-1", method: "save_workbook", params: { name: "save-mix.univer.json", version: 1 } }) },
  });
  await tabsMix.takeCalls();
  const mixSaveResp = await tabsMix.respond({ target_id: mixOpen.target_id, call_id: "ms-1", result: { version: 2 } });
  assert.ok(mixSaveResp.cutoverSaveReceipt);

  const mixBegin = await tabsMix.beginCutover({ operationId: "op-mixed-outgoing" });
  assert.equal(mixBegin.status, "holding", "workbook-only save MUST NOT auto-resolve a mixed LocalStorage+IndexedDB outgoing copy");
  const mixBlocker = mixBegin.blockers.find((b) => b.kind === "outgoing_draft");
  assert.ok(mixBlocker, "mixed outgoing copy MUST remain a blocking outgoing_draft");
  await assert.rejects(
    tabsMix.resolveCutoverItem({
      itemId: mixBlocker.itemId,
      kind: "saved",
      sha256: mixBlocker.sha256,
      savedRevision: "2",
      saveReceiptId: mixSaveResp.cutoverSaveReceipt.saveReceiptId,
    }),
    /app_cutover_save_unverified|does not match/i,
    "workbook-only save receipt MUST NOT be accepted to resolve a mixed LocalStorage+IndexedDB outgoing copy",
  );
});
