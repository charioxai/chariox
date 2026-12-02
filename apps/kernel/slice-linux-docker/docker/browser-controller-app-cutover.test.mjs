import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import vm from "node:vm";

import { AppTabs } from "./browser-controller-apps.mjs";
import { readProfileDraftsFromDisk } from "./browser-controller-app-cutover.mjs";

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

function fakeCutoverBrowser(overrides = {}) {
  const sent = [];
  const listeners = new Set();
  const pageState = new Map();
  let targets = 0;
  let sessions = 0;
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
        const state = pageState.get(sessionId) ?? { fenced: false, draft: { dirty: false } };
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
          return { result: { value: state.draft } };
        }
        return { result: { value: true } };
      }
      if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: `doc-${sessionId}` } } };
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
    /confirmedItemId/i,
  );

  // Verified save receipt + verified on-disk export clear the blockers.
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
});

test("BRIDGE_SOURCE __charioxCutoverProtectOutgoing invokes Univer-style beforeUpdate under the fence without prior reload and propagates failures", async () => {
  const { browser, connection } = fakeCutoverBrowser();
  const tabs = new AppTabs(browser);
  await tabs.open({ origin_label: "univer", installation_id: "univer", assets: [asset("index.html", "<p>u</p>")] });
  const bridgeSource = connection.sent.find((m) => m.method === "Page.addScriptToEvaluateOnNewDocument").params.source;

  // Scenario A: Dirty in-memory workbook flushed ONLY when beforeUpdate runs (localStorage starts empty).
  const storage = new Map();
  let inMemoryWorkbook = { sheet1: { A1: "unsaved-in-memory" }, baseRevision: "11" };
  let fenceActiveDuringBeforeUpdate = false;
  const listeners = new Map();
  const doc = {
    readyState: "complete",
    documentElement: {
      attrs: new Map(),
      setAttribute(k, v) { this.attrs.set(k, v); },
      removeAttribute(k) { this.attrs.delete(k); },
    },
    addEventListener(type, fn) { listeners.set(type, fn); },
    removeEventListener(type) { listeners.delete(type); },
    querySelectorAll() { return []; },
  };
  const ctx = vm.createContext({
    document: doc,
    location: { pathname: "/" },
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

  // Storage is empty before protectOutgoing runs; protectOutgoing must invoke beforeUpdate under the fence.
  assert.equal(storage.size, 0);
  const captured = await ctx.__charioxCutoverProtectOutgoing("cutover", 1000);
  assert.equal(fenceActiveDuringBeforeUpdate, true, "edit fence must already be active when beforeUpdate runs");
  assert.equal(captured.ok, true);
  assert.equal(captured.dirty, true);
  assert.equal(captured.storageKey, "chariox.univer.draft");
  assert.match(captured.payload.localStorage["chariox.univer.draft"], /unsaved-in-memory/);

  // Scenario B: A throwing beforeUpdate handler MUST fail cutover capture (not report clean!).
  const failCtx = vm.createContext({
    document: doc,
    location: { pathname: "/" },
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
  assert.equal(failed.code, "before_update_failed");
  assert.match(failed.message, /workbook serialization crashed/);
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

  // 3. Page.reload acknowledged by CDP with no Page.frameNavigated before commit timeout MUST restore old assets and release fence.
  await tabsErr.reload({ target_id: openedErr.target_id, entry: "v2.html", assets: [asset("v2.html", "<p>v2</p>")] });
  assert.equal(errFixture.pageState.get(errSession).fenced, true, "fence stays held while awaiting Page.frameNavigated");
  await new Promise((r) => setTimeout(r, 80));
  assert.equal(tabsErr.apps.get(errSession).entry, "index.html", "entry restored when reload fails to commit");
  assert.equal(errFixture.pageState.get(errSession).fenced, false, "edit fence released when reload commit times out");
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
  // written by browser-app-drafts.mjs (`chariox.form-draft.v1:/`), plus an empty tombstone origin that must be ignored.
  const idbTodoDir = join(profileDir, "Default", "IndexedDB", "https_app.todo.invalid_0.indexeddb.leveldb");
  await mkdir(idbTodoDir, { recursive: true });
  await writeFile(join(idbTodoDir, "000003.log"), buildLevelDbLog([
    { key: Buffer.from("chariox.form-draft.v1:/"), value: Buffer.from('{"[\\"form\\",\\"INPUT\\",\\"title\\"]":"buy milk"}') },
  ], 1));

  const idbEmptyDir = join(profileDir, "Default", "IndexedDB", "https_app.clean.invalid_0.indexeddb.leveldb");
  await mkdir(idbEmptyDir, { recursive: true });
  await writeFile(join(idbEmptyDir, "000003.log"), buildLevelDbLog([
    { key: Buffer.from("chariox.form-draft.v1:/"), value: Buffer.from("{}") },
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

  // Uncaptured Tab disappearance / capture failure requires explicit acknowledgeCaptureFailure + confirmedReason to discard.
  const { browser: bUncaptured, pageState: psUncaptured } = fakeCutoverBrowser();
  const tabsUncaptured = new AppTabs(bUncaptured, { cutover: { recoveryDir } });
  await tabsUncaptured.open({ origin_label: "broken", installation_id: "broken", assets: [asset("index.html", "x")] });
  const brokenSession = [...tabsUncaptured.apps.keys()][0];
  psUncaptured.set(brokenSession, {
    fenced: false,
    capture: async () => ({ ok: false, code: "before_update_failed", message: "serialization failed" }),
  });
  const brokenStart = await tabsUncaptured.beginCutover();
  assert.equal(brokenStart.status, "holding");
  const brokenItem = brokenStart.liveTabs[0];
  assert.ok(brokenItem.captureError);
  await assert.rejects(
    tabsUncaptured.resolveCutoverItem({ itemId: brokenItem.id, kind: "discarded", confirmedBy: "owner-1", confirmedItemId: brokenItem.id }),
    /acknowledgeCaptureFailure/i,
  );
  await tabsUncaptured.resolveCutoverItem({
    itemId: brokenItem.id,
    kind: "discarded",
    confirmedBy: "owner-1",
    confirmedItemId: brokenItem.id,
    acknowledgeCaptureFailure: true,
    confirmedReason: "owner verified external copy",
  });
  assert.equal(tabsUncaptured.verifyCutover().ready, true);
});
