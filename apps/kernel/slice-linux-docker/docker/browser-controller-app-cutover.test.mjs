import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { AppTabs } from "./browser-controller-apps.mjs";

const asset = (path, text, contentType = "text/html") => ({
  path,
  content_type: contentType,
  body_base64: Buffer.from(text).toString("base64"),
});

function fakeBrowser({ onEvaluate } = {}) {
  let nextId = 0;
  const listeners = new Set();
  const sent = [];
  const closedTargets = [];
  const connection = {
    sent,
    windowState: "normal",
    subscribe(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    async emit(message) {
      for (const fn of [...listeners]) await fn(message);
    },
    async send(method, params, sessionId, options) {
      sent.push({ method, params, sessionId, options });
      if (method === "Target.getTargets") return { targetInfos: [] };
      if (method === "Target.createTarget") return { targetId: `t${++nextId}` };
      if (method === "Browser.getWindowForTarget") return { windowId: 1 };
      if (method === "Browser.getWindowBounds") return { bounds: { windowState: connection.windowState } };
      if (method === "Browser.setWindowBounds") {
        connection.windowState = params.bounds.windowState;
        return {};
      }
      if (method === "Runtime.evaluate" && onEvaluate) {
        return await onEvaluate({ params, sessionId, options });
      }
      return {};
    },
  };
  const browser = {
    closedTargets,
    async ensureConnection() { return connection; },
    async ensureTargetSession(_conn, targetId) { return `s-${targetId}`; },
    async closePageTarget(_conn, targetId) { closedTargets.push(targetId); },
  };
  return { browser, connection };
}

test("L17 cutover barrier closes admission, settles paused in-flight open before registration, and pins foreground + background Tabs past idle deadline", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-l17-cutover-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");
  let clock = 1_000;
  const pausedCreate = Promise.withResolvers();
  const enteredCreate = Promise.withResolvers();
  const draftsBySession = new Map([
    ["s-t1", { dirty: true, entityId: "sheet-fg", baseRevision: "7", payload: { cellA1: "unsaved-fg" } }],
    ["s-t2", { dirty: true, entityId: "sheet-bg", baseRevision: "3", payload: { cellB2: "unsaved-bg" } }],
  ]);

  const { browser, connection } = fakeBrowser({
    onEvaluate: async ({ params, sessionId }) => {
      if (params.expression.includes("__charioxCutoverProtectOutgoing")) {
        return { result: { value: draftsBySession.get(sessionId) ?? { dirty: false } } };
      }
      return { result: { value: true } };
    },
  });
  const baseSend = connection.send.bind(connection);
  let createCount = 0;
  connection.send = async (method, params, sessionId, options) => {
    if (method === "Target.createTarget" && ++createCount === 2) {
      enteredCreate.resolve();
      await pausedCreate.promise;
    }
    return baseSend(method, params, sessionId, options);
  };

  const tabs = new AppTabs(browser, {
    idleMs: 1_000,
    now: () => clock,
    cutover: { recoveryDir },
  });

  // Open foreground Tab t1 first.
  const fg = await tabs.open({
    origin_label: "univer-fg",
    installation_id: "inst-fg",
    assets: [asset("index.html", "<p>fg</p>")],
  });
  assert.equal(fg.target_id, "t1");
  await connection.emit({ method: "Page.frameNavigated", sessionId: "s-t1", params: { frame: { id: "f1", loaderId: "doc-1" } } });

  // Start background agent-opened Tab t2 and pause it BEFORE Target.createTarget registers it in tabs.apps!
  const bgOpen = tabs.open({
    origin_label: "univer-bg",
    installation_id: "inst-bg",
    projection: { kind: "agent", agent: "agent-1" },
    assets: [asset("index.html", "<p>bg</p>")],
  });
  await enteredCreate.promise;
  assert.equal(tabs.apps.size, 1, "background open has not registered its target yet");

  // Begin cutover while the background open is still paused before registration.
  let beginSettled = false;
  const cutoverPromise = tabs.beginCutover().then((res) => { beginSettled = true; return res; });
  await Promise.resolve();
  assert.equal(beginSettled, false, "cutover must wait for in-flight open() before inventorying");

  // Any NEW open arriving after cutover begins is rejected immediately under the admission fence.
  await assert.rejects(
    tabs.open({ origin_label: "late-app", installation_id: "inst-late", assets: [asset("index.html", "<p>late</p>")] }),
    /admission is closed/i,
  );

  // Release the paused open; cutover must wait for it and include BOTH t1 (fg) and t2 (bg) in the inventory.
  pausedCreate.resolve();
  const bg = await bgOpen;
  assert.equal(bg.target_id, "t2");
  const begun = await cutoverPromise;
  assert.equal(begun.status, "holding");
  assert.equal(begun.admissionClosed, true);
  assert.deepEqual(begun.pinnedTargets.sort(), ["t1", "t2"]);
  assert.equal(begun.blockers.length, 2);
  assert.equal(begun.liveTabs.find((x) => x.targetId === "t2")?.background, true);

  // Advance clock well past idleMs: NEITHER foreground t1 NOR background t2 may retire!
  clock += 600_000;
  await tabs.retireIdle();
  assert.deepEqual(browser.closedTargets, []);
  assert.equal(tabs.apps.size, 2);

  // Post-verification / active-cutover mutations (agent invoke, input, reload, mutating bridge call) are rejected!
  await assert.rejects(
    tabs.agent({ target_id: "t1", agent: "agent-1", call: "invoke", name: "edit_cell", input: { cell: "A1" } }),
    /fenced read-only/i,
  );
  await assert.rejects(
    tabs.input(tabs.apps.get("s-t1"), "agent-1", async () => "nope"),
    /fenced read-only/i,
  );
  await assert.rejects(
    tabs.reload({ target_id: "t1", assets: [asset("index.html", "<p>v2</p>")] }),
    /fenced read-only/i,
  );
  await connection.emit({
    method: "Runtime.bindingCalled",
    sessionId: "s-t1",
    params: { name: "__charioxAppCall", payload: JSON.stringify({ id: "c1", method: "edit_cell", params: {} }) },
  });
  await new Promise((r) => setTimeout(r, 10));
  const fencedReply = connection.sent.filter((m) => m.method === "Runtime.evaluate" && m.params.expression.includes("APP_CUTOVER_FENCED"));
  assert.equal(fencedReply.length, 1, "mutating bridge call must be rejected with APP_CUTOVER_FENCED");

  // Durable recovery copies were written on disk with exact SHA-256.
  const fgTab = begun.liveTabs.find((x) => x.targetId === "t1");
  const bgTab = begun.liveTabs.find((x) => x.targetId === "t2");
  const fgSaved = JSON.parse(await readFile(fgTab.copyPath, "utf8"));
  assert.equal(fgSaved.sha256, fgTab.sha256);
  assert.equal(fgSaved.baseRevision, "7");
  assert.equal(createHash("sha256").update(Buffer.from(fgSaved.payloadBase64, "base64")).digest("hex"), fgTab.sha256);

  // Stale or mismatched (revision, sha256) discard is rejected.
  assert.throws(
    () => tabs.resolveCutoverItem({ itemId: fgTab.id, kind: "discarded", revision: "6", sha256: fgTab.sha256, confirmedBy: "owner" }),
    /exact \(revision, sha256\)/i,
  );
  assert.throws(
    () => tabs.resolveCutoverItem({ itemId: fgTab.id, kind: "discarded", revision: "7", sha256: "0".repeat(64), confirmedBy: "owner" }),
    /exact \(revision, sha256\)/i,
  );

  // Resolve both items with exact metadata; verify becomes ready while admission fence stays held!
  tabs.resolveCutoverItem({ itemId: fgTab.id, kind: "exported", revision: "7", sha256: fgTab.sha256, exportPath: fgTab.copyPath });
  tabs.resolveCutoverItem({ itemId: bgTab.id, kind: "discarded", revision: "3", sha256: bgTab.sha256, confirmedBy: "owner" });
  const verified = tabs.verifyCutover();
  assert.equal(verified.ready, true);
  assert.equal(verified.admissionClosed, true, "admission fence must remain held continuously through activation");

  // Even after verification passes, post-verification edits remain rejected under the held fence.
  await assert.rejects(
    tabs.agent({ target_id: "t1", agent: "agent-1", call: "invoke", name: "edit_cell", input: {} }),
    /fenced read-only/i,
  );

  // Clean abort releases admission and edit fences so normal opens and edits resume.
  const aborted = await tabs.abortCutover();
  assert.equal(aborted.aborted, true);
  assert.equal(aborted.admissionClosed, false);
  const afterAbort = await tabs.open({ origin_label: "after-abort", installation_id: "inst-after", assets: [asset("index.html", "<p>ok</p>")] });
  assert.equal(afterAbort.target_id, "t3");
});

test("L17 pre-dispatch outgoing protection fences, copies, and aborts on failure/timeout for BOTH changed-assets open() and reload()", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-l17-outgoing-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const recoveryDir = join(dir, "recovery");
  let evalMode = "timeout";

  const { browser, connection } = fakeBrowser({
    onEvaluate: async ({ params }) => {
      if (params.expression.includes("__charioxCutoverProtectOutgoing")) {
        if (evalMode === "timeout") {
          return await new Promise(() => {});
        }
        return {
          result: {
            value: {
              dirty: true,
              entityId: `doc-${evalMode}`,
              baseRevision: evalMode === "navigate" ? "11" : "12",
              payload: { content: `unsaved-${evalMode}` },
            },
          },
        };
      }
      return { result: { value: true } };
    },
  });

  const tabs = new AppTabs(browser, { cutover: { recoveryDir, captureTimeoutMs: 40 } });
  await tabs.open({
    origin_label: "docs-app",
    installation_id: "inst-docs",
    assets: [asset("index.html", "<p>v1</p>")],
  });

  // 1. Timeout on changed-assets open() aborts Page.navigate, preserves v1 assets, and releases outgoing fence.
  connection.sent.length = 0;
  await assert.rejects(
    tabs.open({
      origin_label: "docs-app",
      installation_id: "inst-docs",
      assets: [asset("index.html", "<p>v2</p>")],
    }),
    /timed out capturing outgoing/i,
  );
  assert.equal(connection.sent.some((m) => m.method === "Page.navigate"), false, "Page.navigate must be aborted on capture timeout");
  assert.equal(Buffer.from(tabs.apps.get("s-t1").assets.get("index.html").body, "base64").toString(), "<p>v1</p>");
  assert.equal(tabs.cutover.isDocumentFenced("t1"), false, "outgoing fence must be released on capture timeout");

  // 2. Timeout on reload() aborts Page.reload, preserves v1 assets, and releases outgoing fence.
  connection.sent.length = 0;
  await assert.rejects(
    tabs.reload({ target_id: "t1", assets: [asset("index.html", "<p>v2</p>")] }),
    /timed out capturing outgoing/i,
  );
  assert.equal(connection.sent.some((m) => m.method === "Page.reload"), false, "Page.reload must be aborted on capture timeout");
  assert.equal(Buffer.from(tabs.apps.get("s-t1").assets.get("index.html").body, "base64").toString(), "<p>v1</p>");
  assert.equal(tabs.cutover.isDocumentFenced("t1"), false, "outgoing fence must be released on reload capture timeout");

  // 3. Successful changed-assets open() captures durable copy and HOLDS outgoing fence until Page.frameNavigated!
  evalMode = "navigate";
  await tabs.open({
    origin_label: "docs-app",
    installation_id: "inst-docs",
    assets: [asset("index.html", "<p>v2</p>")],
  });
  assert.equal(tabs.cutover.isDocumentFenced("t1"), true, "outgoing fence must stay held until Page.frameNavigated");
  await assert.rejects(
    tabs.agent({ target_id: "t1", agent: "agent-1", call: "invoke", name: "edit", input: {} }),
    /fenced read-only/i,
  );
  await connection.emit({ method: "Page.frameNavigated", sessionId: "s-t1", params: { frame: { id: "f", loaderId: "doc-2" } } });
  assert.equal(tabs.cutover.isDocumentFenced("t1"), false, "Page.frameNavigated clears outgoing fence");

  // 4. Successful reload() captures durable copy and HOLDS outgoing fence until Page.frameNavigated!
  evalMode = "reload";
  await tabs.reload({ target_id: "t1", assets: [asset("index.html", "<p>v3</p>")] });
  assert.equal(tabs.cutover.isDocumentFenced("t1"), true, "reload outgoing fence must stay held until Page.frameNavigated");
  await connection.emit({ method: "Page.frameNavigated", sessionId: "s-t1", params: { frame: { id: "f", loaderId: "doc-3" } } });
  assert.equal(tabs.cutover.isDocumentFenced("t1"), false);

  // Both outgoing navigation and reload copies must block cutover until resolved!
  evalMode = "clean";
  const { browser: b2 } = fakeBrowser();
  void b2;
  const begun = await tabs.beginCutover();
  assert.equal(begun.outgoingCopies.length, 2, "both outgoing navigate and reload drafts must be tracked by cutover");
  for (const copy of begun.outgoingCopies) {
    const onDisk = JSON.parse(await readFile(copy.copyPath, "utf8"));
    assert.equal(onDisk.sha256, copy.sha256);
  }
});

test("L17 cutover inventories persisted predecessor-profile drafts with zero open Tabs, holds on unreadable profile, and holds on live Tab crash", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-l17-profile-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const profileDir = join(dir, "profile");
  const draftsDir = join(profileDir, "app-web-storage-drafts");
  const recoveryDir = join(dir, "recovery");
  await mkdir(draftsDir, { recursive: true });
  await writeFile(
    join(draftsDir, "univer.json"),
    JSON.stringify({
      origin: "https://app.univer.invalid",
      installation: "inst-univer",
      entityId: "wb-1",
      baseRevision: "4",
      storageKey: "chariox.univer.draft",
      dirty: true,
      payload: { cells: { A1: "persisted-zero-tab-draft" } },
    }),
  );

  // Case A: zero open Tabs — persisted profile draft copied directly before any legacy view initializes.
  const { browser } = fakeBrowser();
  const tabs = new AppTabs(browser, { cutover: { profileDir, recoveryDir } });
  assert.equal(tabs.apps.size, 0);
  const begun = await tabs.beginCutover();
  assert.equal(begun.status, "holding");
  assert.equal(begun.profileDrafts.length, 1);
  assert.equal(begun.profileDrafts[0].storageKey, "chariox.univer.draft");
  const recovered = JSON.parse(await readFile(begun.profileDrafts[0].copyPath, "utf8"));
  assert.equal(recovered.sha256, begun.profileDrafts[0].sha256);
  assert.equal(recovered.baseRevision, "4");
  tabs.resolveCutoverItem({
    itemId: begun.profileDrafts[0].id,
    kind: "exported",
    revision: "4",
    sha256: begun.profileDrafts[0].sha256,
    exportPath: begun.profileDrafts[0].copyPath,
  });
  assert.equal(tabs.verifyCutover().ready, true);

  // Case B: unreadable predecessor profile MUST hold cutover (never treated as empty).
  const { browser: bUnreadable } = fakeBrowser();
  const tabsUnreadable = new AppTabs(bUnreadable, {
    cutover: {
      recoveryDir,
      profileDraftReader: async () => { throw new Error("EACCES: profile leveldb locked"); },
    },
  });
  const held = await tabsUnreadable.beginCutover();
  assert.equal(held.status, "holding");
  assert.ok(held.blockers.some((b) => b.kind === "unreadable_profile"));
  assert.equal(tabsUnreadable.verifyCutover().ready, false);

  // Case C: live Tab crash/disappearance during cutover holds verification.
  const { browser: bCrash, connection: cCrash } = fakeBrowser({
    onEvaluate: async () => ({ result: { value: { dirty: true, entityId: "c1", baseRevision: "2", payload: { x: 1 } } } }),
  });
  const tabsCrash = new AppTabs(bCrash, { cutover: { recoveryDir } });
  await tabsCrash.open({ origin_label: "crash-app", installation_id: "inst-crash", assets: [asset("index.html", "<p>x</p>")] });
  await tabsCrash.beginCutover();
  await cCrash.emit({ method: "Target.detachedFromTarget", params: { sessionId: "s-t1" } });
  const afterCrash = tabsCrash.verifyCutover();
  assert.equal(afterCrash.ready, false);
  assert.ok(afterCrash.blockers.some((b) => b.kind === "missing_tab"));
});
