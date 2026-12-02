import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import vm from "node:vm";

import { AppTabs } from "./browser-controller-apps.mjs";
import {
  decodeBlinkSerializedValue,
  decodeChromiumIdbStringKey,
  readProfileDraftsFromDisk,
} from "./browser-controller-app-cutover.mjs";
import { resolveColdProfileDir } from "./linux-browser-user.mjs";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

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

/** Encodes a real Chromium IndexedDB ObjectStoreDataKey string key (KeyPrefix + 0x02 + varint + UTF-16BE). */
function encodeChromiumIdbStringKey(str, dbId = 1, osId = 1) {
  const utf16be = Buffer.alloc(str.length * 2);
  for (let i = 0; i < str.length; i++) {
    const code = str.charCodeAt(i);
    utf16be[i * 2] = (code >> 8) & 0xff;
    utf16be[i * 2 + 1] = code & 0xff;
  }
  return Buffer.concat([
    Buffer.from([0x00, dbId, osId, 1, 0x02]),
    encodeVarint(str.length),
    utf16be,
  ]);
}

/** Encodes a plain JS string-valued object using Blink + V8 ValueSerializer wire format. */
function encodeBlinkSerializedObject(obj, version = 1) {
  const parts = [encodeVarint(version), Buffer.from([0xff, 20, 0xff, 15, 0x6f])];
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
    return Buffer.concat([Buffer.from([0x63]), encodeVarint(b.length), b]);
  };
  for (const [k, v] of entries) {
    parts.push(encodeStr(k), encodeStr(String(v)));
  }
  parts.push(Buffer.from([0x7b]), encodeVarint(entries.length));
  return Buffer.concat(parts);
}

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

  // Record a real controller-verified save receipt, then resolve fg (saved) and bg (exported).
  tabs.cutover.recordSaveReceipt({
    targetId: fg.target_id,
    receiptId: "rcpt-43",
    revision: "43",
    sha256: fgItem.sha256,
  });
  await tabs.resolveCutoverItem({
    itemId: fgItem.id,
    kind: "saved",
    saveReceiptId: "rcpt-43",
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
  assert.equal(mockButton.disabled, true, "interactive buttons must be disabled under fence");
  assert.equal(mockInput.disabled, true, "inputs must be disabled under fence");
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

  // Releasing the fence restores inert and control disabled states cleanly.
  ctx.__charioxCutoverFence(false);
  assert.equal(doc.documentElement.inert, false);
  assert.equal(mockButton.disabled, false);
  assert.equal(mockInput.disabled, false);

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

  // Build real Chromium IndexedDB LevelDB (`Default/IndexedDB/https_app.todo.invalid_0.indexeddb.leveldb`)
  // using Chromium ObjectStoreDataKey (KeyPrefix + 0x02 + varint + UTF-16BE) and Blink/V8 structured-clone values:
  // - real dirty form draft `chariox.form-draft.v1:/` -> `{ '["form","INPUT","title"]': "buy milk" }`
  // - real cleared empty tombstone `{}` (`'o'` `'{'` `0x00`) that MUST be ignored as clean.
  const draftKey = encodeChromiumIdbStringKey("chariox.form-draft.v1:/");
  assert.equal(decodeChromiumIdbStringKey(draftKey), "chariox.form-draft.v1:/");
  const dirtyVal = encodeBlinkSerializedObject({ '["form","INPUT","title"]': "buy milk" });
  assert.deepEqual(decodeBlinkSerializedValue(dirtyVal), { '["form","INPUT","title"]': "buy milk" });
  const emptyTombstoneVal = encodeBlinkSerializedObject({});
  assert.deepEqual(decodeBlinkSerializedValue(emptyTombstoneVal), {});

  const idbTodoDir = join(profileDir, "Default", "IndexedDB", "https_app.todo.invalid_0.indexeddb.leveldb");
  await mkdir(idbTodoDir, { recursive: true });
  await writeFile(join(idbTodoDir, "000003.log"), buildLevelDbLog([
    { key: draftKey, value: dirtyVal },
  ], 1));

  const idbEmptyDir = join(profileDir, "Default", "IndexedDB", "https_app.clean.invalid_0.indexeddb.leveldb");
  await mkdir(idbEmptyDir, { recursive: true });
  await writeFile(join(idbEmptyDir, "000003.log"), buildLevelDbLog([
    { key: draftKey, value: emptyTombstoneVal },
  ], 1));

  const found = await readProfileDraftsFromDisk(profileDir);
  assert.equal(found.length, 2, "must detect both Univer LocalStorage and Todo IndexedDB drafts while ignoring websites, deleted keys, and empty tombstones");
  const univerDraft = found.find((d) => d.origin === "https://app.univer.invalid");
  const todoDraft = found.find((d) => d.origin === "https://app.todo.invalid");
  assert.ok(univerDraft);
  assert.equal(univerDraft.baseRevision, "19");
  assert.match(univerDraft.payloadBytes.toString("utf8"), /closed-tab-edit/);
  assert.doesNotMatch(univerDraft.payloadBytes.toString("utf8"), /deleted\.key/);
  assert.ok(todoDraft);
  assert.match(todoDraft.payloadBytes.toString("utf8"), /buy milk/);

  // Corrupt Blink/V8 IndexedDB value MUST fail closed (never silently skipped!).
  const corruptIdbProfile = join(dir, "corrupt-idb-profile");
  const corruptIdbDir = join(corruptIdbProfile, "Default", "IndexedDB", "https_app.todo.invalid_0.indexeddb.leveldb");
  await mkdir(corruptIdbDir, { recursive: true });
  await writeFile(join(corruptIdbDir, "000001.log"), buildLevelDbLog([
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
    tabsUncaptured.resolveCutoverItem({ itemId: brokenItem.id, kind: "discarded", _authenticatedOwner: "owner-1", confirmedBy: "owner-1", confirmedItemId: brokenItem.id }),
    /acknowledgeCaptureFailure/i,
  );
  await tabsUncaptured.resolveCutoverItem({
    itemId: brokenItem.id,
    kind: "discarded",
    _authenticatedOwner: "owner-1",
    confirmedBy: "owner-1",
    confirmedItemId: brokenItem.id,
    acknowledgeCaptureFailure: true,
    confirmedReason: "owner verified external copy",
  });
  assert.equal(tabsUncaptured.verifyCutover().ready, true);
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
