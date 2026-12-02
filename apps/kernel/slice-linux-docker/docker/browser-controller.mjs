#!/usr/bin/env node

import { realpathSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import readline from "node:readline";
import { fileURLToPath } from "node:url";

import { BrowserCdpClient, BrowserControllerError } from "./browser-controller-cdp.mjs";
import { BrowserActionError } from "./browser-controller-actions.mjs";
import { BrowserMemoryPressureError } from './browser-memory.mjs';
import { AppTabs } from "./browser-controller-apps.mjs";
import {
  BrowserResourceInventoryError,
  observeBrowserResources,
  validateBrowserResourceInventory,
} from "./browser-controller-resources.mjs";

import { managedCanonicalDisplay } from "./browser-controller-display.mjs";
import { redactObservation, redactSnapshot } from "./browser-controller-snapshot.mjs";

import {hostErrorLabel} from './kernel-browser-error-label.mjs';
import {RoomSharedDisplay} from './room-shared-display.mjs';
import {roomDisplayTiming} from './kernel-browser-timing.mjs';
import {RoomNativeAccessibility} from "./room-native-accessibility.mjs";
import {UserDomainRefusal} from "./kernel-browser-refusal.mjs";
import { roomCardRegion, releaseRoomCardRegion, disposeRoomCardRegions } from './browser-controller-room-card-region.mjs';
import { roomPageDisplay } from './browser-controller-page-display.mjs';
let browserImportModule;

export async function handleBrowserControllerRequest(request, options = {}) {
  const browser = options.browser ?? new BrowserCdpClient();
  // Kernel-owned registry replay precedes raw CDP reads and their compaction.
  for (const value of request?.protected_values ?? []) {
    if (typeof value === "string" && value) browser.protectedValues?.add(value);
  }
  const result = await handleBrowserControllerRequestInner(request, { ...options, browser });
  // MP-08/MP-11: this adapter returns only shared protected frame packets and
  // opaque identities. Treating compressed bytes as text corrupts their codec.
  if(request.method==='room.display'&&result.ok)return result;
  if (request.method === 'browser.snapshot' && result.ok) return { ...result, result: redactSnapshot(result.result, browser.protectedValues ?? []) };
  return redactObservation(result, browser.protectedValues ?? []);
}

async function handleBrowserControllerRequestInner(
  request,
  {
    processId = process.pid,
    browser = new BrowserCdpClient(),
    resourceInventory = observeBrowserResources,
    signal,
  } = {},
) {
  // Installed on the first request so the connection hook exists before any
  // command (not only App commands) reconnects the browser.
  if (browser && typeof browser === "object") {
    const profileDir = process.env.CHARIOX_BROWSER_PROFILE_DIR
      ?? process.env.CHARIOX_SLICE_CHROME_PROFILE
      ?? process.env.CHROME_PROFILE
      ?? (process.env.HOME ? path.join(process.env.HOME, ".chariox/browser/chromium") : null);
    const recoveryDir = process.env.CHARIOX_APP_CUTOVER_RECOVERY_DIR
      ?? (process.env.CHARIOX_SLICE_PRIVATE_ROOT
        ? path.join(process.env.CHARIOX_SLICE_PRIVATE_ROOT, "runtime/app-cutover-recovery")
        : (profileDir ? path.join(path.dirname(profileDir), "cutover-recovery") : null));
    browser.appTabs ??= new AppTabs(browser, { cutover: { profileDir, recoveryDir } });
  }
  if (!request || !Number.isSafeInteger(request.id) || request.id <= 0) {
    return errorResponse(request?.id ?? null, "invalid_request", "request id must be a positive integer");
  }
  try {
    if (request.method === "room.display") {
      browser.roomComputer ??= new RoomNativeAccessibility();
      browser.roomDisplay ??= new RoomSharedDisplay({binding:viewport=>browser.roomComputer.displayBinding(viewport,browser)},
        {timing:roomDisplayTiming()});
      try{return successResponse(request.id,await browser.roomDisplay.request(request.params,{signal}));}
      catch(error){if(error instanceof UserDomainRefusal)throw error;return errorResponse(request.id,'room_display_unavailable',hostErrorLabel(error));}
    }
    if (["computer.snapshot", "computer.target_action"].includes(request.method)) {
      browser.roomComputer ??= new RoomNativeAccessibility();
      return successResponse(request.id, await browser.roomComputer.request({...request.params,op:request.method.slice(9)},{signal}));
    }
    if (request.method === "health") {
      return successResponse(request.id, {
        state: "ready",
        process_id: processId,
        diagnostic_code: null,
      });
    }
    if (request.method === "browser.reconcile") {
      const reconciled = await browser.reconcile(request.params?.viewport, {
        browserBarVisible: request.params?.browser_bar_visible,
        appPanelCssWidth: request.params?.app_panel_css_width,
      });
      const observedInventory = reconciled?.resource_inventory
        ?? await resourceInventory();
      return successResponse(
        request.id,
        {
          ...reconciled,
          resource_inventory: validateBrowserResourceInventory(observedInventory),
        },
      );
    }
    if (request.method === "browser.notes.observe") return successResponse(request.id, await browser.observeNote(request.params));
    if (request.method === "browser.popup_region") {
      return successResponse(request.id, await roomCardRegion(browser, request.params, { signal }));
    }
    if (request.method === "browser.popup_region.release") {
      return successResponse(request.id, await releaseRoomCardRegion(browser, request.params));
    }
    if (request.method === "browser.page_display") {
      return successResponse(request.id,await roomPageDisplay(browser,request.params,{signal}));
    }
    if (request.method === "browser.snapshot") {
      return successResponse(
        request.id,
        await browser.snapshot(request.params),
      );
    }
    if (request.method === "browser.tab") {
      return successResponse(
        request.id,
        await browser.manageTab(request.params, { signal }),
      );
    }
    if (request.method === "browser.action") {
      return successResponse(
        request.id,
        await browser.performAction(request.params, { signal }),
      );
    }
    if (request.method === "browser.navigate") {
      return successResponse(
        request.id,
        await browser.navigate(request.params, { signal }),
      );
    }
    if (request.method === "browser.history") {
      return successResponse(
        request.id,
        await browser.manageHistory(request.params, { signal }),
      );
    }
    if (request.method === "browser.wait") {
      return successResponse(
        request.id,
        await browser.wait(request.params),
      );
    }
    if (request.method === "browser.dialog") {
      return successResponse(
        request.id,
        await browser.handleDialog(request.params, { signal }),
      );
    }
    if (request.method === "browser.downloads.configure") {
      return successResponse(
        request.id,
        await browser.configureDownloads(request.params, { signal }),
      );
    }
    if (request.method === "browser.downloads.cancel") {
      return successResponse(request.id, await browser.cancelDownload(request.params));
    }
    if (request.method === "browser.artifact") {
      return successResponse(request.id, await browser.captureArtifact(request.params));
    }
    if (request.method === "browser.upload") {
      return successResponse(
        request.id,
        await browser.uploadFiles(request.params, { signal }),
      );
    }
    if (request.method === "browser.permission") {
      return successResponse(
        request.id,
        await browser.setPermission(request.params, { signal }),
      );
    }
    if (request.method.startsWith?.("browser.app.")) {
      const apps = browser.appTabs;
      if (request.method === "browser.app.open") return successResponse(request.id, await apps.open(request.params));
      if (request.method === "browser.app.close") return successResponse(request.id, await apps.close(request.params));
      if (request.method === "browser.app.inspect") return successResponse(request.id, await apps.inspect(request.params));
      if (request.method === "browser.app.calls") return successResponse(request.id, await apps.takeCalls(request.params));
      if (request.method === "browser.app.respond") return successResponse(request.id, await apps.respond(request.params));
      if (request.method === "browser.app.reload") return successResponse(request.id, await apps.reload(request.params));
      if (request.method === "browser.app.layout") return successResponse(request.id, await apps.layout(request.params));
      if (request.method === "browser.app.agent") return successResponse(request.id, await apps.agent(request.params));
      if (request.method === "browser.app.cutover.begin") return successResponse(request.id, await apps.beginCutover(request.params));
      if (request.method === "browser.app.cutover.resolve") return successResponse(request.id, await apps.resolveCutoverItem(request.params));
      if (request.method === "browser.app.cutover.verify") return successResponse(request.id, await apps.verifyCutover(request.params));
      if (request.method === "browser.app.cutover.abort") return successResponse(request.id, await apps.abortCutover(request.params));
    }
    if (request.method === "browser.events.poll") {
      return successResponse(
        request.id,
        browser.pollEvents(request.params),
      );
    }
    if (request.method === "browser.cookies.import") {
      const modulePath = process.env.CHARIOX_BROWSER_IMPORT_MODULE
        ?? new URL("../../../browser-session-import/production-destination.mjs",import.meta.url).href;
      browserImportModule ??= import(modulePath);
      const {applyProductionBrowserImport} = await browserImportModule;
      return successResponse(request.id,await applyProductionBrowserImport({
        controller:browser,params:request.params,signal,
      }));
    }
    if (request.method === "browser.cookies.recover") {
      const modulePath = process.env.CHARIOX_BROWSER_IMPORT_MODULE
        ?? new URL("../../../browser-session-import/production-destination.mjs",import.meta.url).href;
      browserImportModule ??= import(modulePath);
      const {recoverProductionBrowserImport} = await browserImportModule;
      return successResponse(request.id,await recoverProductionBrowserImport({controller:browser,params:request.params}));
    }
    if (request.method === "shutdown") {
      disposeRoomCardRegions(browser);
      await browser.roomDisplay?.close();
      await browser.close();
      return successResponse(request.id, {
        state: "stopped",
        process_id: null,
        diagnostic_code: null,
      });
    }
    return errorResponse(
      request.id,
      "unknown_method",
      `unknown browser controller method ${JSON.stringify(request.method)}`,
    );
  } catch (error) {
    if(error instanceof UserDomainRefusal)return errorResponse(request.id,error.code,error.message);
    const code =
      error instanceof BrowserControllerError
        || error instanceof BrowserMemoryPressureError
        || error instanceof BrowserActionError
        || error instanceof BrowserResourceInventoryError
        ? error.code
        : "browser_controller_internal";
    return errorResponse(
      request.id,
      code,
      error instanceof Error ? error.message : String(error),
    );
  }
}

export class BrowserControllerStdioServer {
  constructor({
    input = process.stdin,
    output = process.stdout,
    processId = process.pid,
    browser = new BrowserCdpClient(),
    resourceInventory = observeBrowserResources,
    handleRequest = handleBrowserControllerRequest,
    scheduleRequest = classifyScheduling,
  } = {}) {
    this.handleRequest = handleRequest;
    this.scheduleRequest = scheduleRequest;
    this.input = input;
    this.output = output;
    this.processId = processId;
    this.browser = browser;
    this.resourceInventory = resourceInventory;
  }

  async run() {
    const server = this;
    const actions = new Map();
    const pendingRequestIds = new Set();
    const waiting = [];
    const targetOperations = new Map();
    const idleWaiters = [];
    let queued = 0;
    let activeOperations = 0;
    let activeBarrier = false;
    const lines = readline.createInterface({
      input: this.input,
      crlfDelay: Infinity,
      terminal: false,
    });
    for await (const line of lines) {
      if (!line.trim()) {
        continue;
      }
      let request;
      try {
        request = JSON.parse(line);
      } catch (error) {
        this.write(
          errorResponse(
            null,
            "invalid_json",
            error instanceof Error ? error.message : String(error),
          ),
        );
        continue;
      }
      if (!Number.isSafeInteger(request?.id) || request.id <= 0) {
        this.write(errorResponse(request?.id ?? null, "invalid_request", "request id must be a positive integer"));
        continue;
      }
      if (pendingRequestIds.has(request.id)) {
        this.write(errorResponse(request.id, "controller_busy", "controller queue is full or request id is already pending"));
        continue;
      }
      // Cancellation must be read while the serial browser operation is
      // pending. Its acknowledgement is not the action's terminal response.
      if (request.method === "browser.cancel") {
        pendingRequestIds.add(request.id);
        try {
          const target = request.params?.request_id;
          if (!Number.isSafeInteger(target) || target <= 0) {
            this.write(errorResponse(request.id, "invalid_request", "cancellation requires a positive request_id"));
            continue;
          }
          const action = actions.get(target);
          action?.controller.abort();
          // Ordinary browser operations may be inside a CDP send that cannot
          // observe AbortSignal until the fake/real browser returns. Do not
          // deadlock their cancellation acknowledgement on that send. Cookie
          // import is the exception: its acknowledgement promises that the
          // rollback cleanup has completed before the caller retries.
          if (action?.method === "browser.cookies.import") await action.stopped;
          const accepted = Boolean(action) && (action.method !== "browser.cookies.import"
            || action.response?.result?.status === "rolled_back"
            || action.response?.error?.code === "browser_action_cancelled");
          this.write(successResponse(request.id, { accepted }));
        } finally {
          pendingRequestIds.delete(request.id);
        }
        continue;
      }
      if (queued >= 64) {
        this.write(errorResponse(request.id, "controller_busy", "controller queue is full or request id is already pending"));
        continue;
      }
      let stopAction;
      const controller = ["computer.target_action", "browser.action", "browser.upload", "browser.downloads.configure", "browser.permission", "browser.tab", "browser.navigate", "browser.history", "browser.dialog", "browser.cookies.import", "host.browser", "host.computer", "host.secret"].includes(request.method) ? new AbortController() : null;
      const action = controller ? {controller,method:request.method,response:null,
        stopped:new Promise(resolve => { stopAction = resolve; })} : null;
      if (action) actions.set(request.id, action);
      pendingRequestIds.add(request.id);
      queued += 1;
      waiting.push({ request, action, stopAction, scheduling: server.scheduleRequest(request, server.browser) });
      pump();
      if (request.method === "shutdown") {
        lines.close();
        break;
      }
    }
    await waitUntilIdle();

    function pump() {
      // Bridge drains may wait for enqueue. They neither hold nor wait for a
      // browser barrier: replies and lifecycle work must progress while idle.
      for (let index = 0; index < waiting.length;) {
        if (waiting[index].scheduling.kind === "bridge") {
          void execute(waiting.splice(index, 1)[0], false);
        } else index += 1;
      }
      while (!activeBarrier) {
        // A queued resize may have changed the applied viewport since admission.
        for (const operation of waiting) {
          if (operation.request.method === "browser.reconcile") {
            operation.scheduling = classifyScheduling(operation.request, server.browser);
          }
        }
        const barrierIndex = waiting.findIndex(({ scheduling }) => scheduling.kind === "barrier");
        if (barrierIndex === 0) {
          if (activeOperations === 0) {
            startBarrier(waiting.shift());
            continue;
          }
          return;
        }
        let limit = barrierIndex < 0 ? waiting.length : barrierIndex;
        let started = false;
        for (let index = 0; index < limit;) {
          const operation = waiting[index];
          if (!canStart(operation, index)) {
            index += 1;
            continue;
          }
          waiting.splice(index, 1);
          limit -= 1;
          startOrdinary(operation);
          started = true;
        }
        if (!started) return;
      }
    }

    function canStart(operation, index) {
      const { kind, targetId } = operation.scheduling;
      if (!targetId) return true;
      const target = targetOperations.get(targetId) ?? { readers: 0, writer: false };
      const earlierForTarget = waiting.slice(0, index)
        .some((candidate) => candidate.scheduling.targetId === targetId);
      if (kind === "mutation") {
        return !target.writer && target.readers === 0 && !earlierForTarget;
      }
      const earlierMutation = waiting.slice(0, index)
        .some((candidate) => candidate.scheduling.targetId === targetId
          && candidate.scheduling.kind === "mutation");
      return !target.writer && !earlierMutation;
    }

    function startOrdinary(operation) {
      const { kind, targetId } = operation.scheduling;
      if (targetId) {
        const target = targetOperations.get(targetId) ?? { readers: 0, writer: false };
        if (kind === "mutation") target.writer = true;
        else target.readers += 1;
        targetOperations.set(targetId, target);
      }
      activeOperations += 1;
      void execute(operation, false);
    }

    function startBarrier(operation) {
      activeBarrier = true;
      void execute(operation, true);
    }

    async function execute(operation, barrier) {
      const { request, action, stopAction, scheduling } = operation;
      try {
        // Queued cancellation must terminalize before physical browser dispatch.
        const response = action?.controller.signal.aborted
          ? errorResponse(request.id, "browser_action_cancelled", "browser action was cancelled")
          : await server.handleRequest(request, {
              processId: server.processId,
              browser: server.browser,
              resourceInventory: server.resourceInventory,
              signal: action?.controller.signal,
            });
        if (action) action.response = response;
        server.write(response);
      } catch (error) {
        server.write(errorResponse(request.id, "browser_controller_internal",
          error instanceof Error ? error.message : String(error)));
      } finally {
        actions.delete(request.id);
        pendingRequestIds.delete(request.id);
        stopAction?.();
        queued -= 1;
        if (barrier) activeBarrier = false;
        else if (scheduling.kind !== "bridge") {
          activeOperations -= 1;
          if (scheduling.targetId) {
            const target = targetOperations.get(scheduling.targetId);
            if (scheduling.kind === "mutation") target.writer = false;
            else target.readers -= 1;
            if (target.readers === 0 && !target.writer) targetOperations.delete(scheduling.targetId);
          }
        }
        pump();
        if (queued === 0 && waiting.length === 0 && activeOperations === 0 && !activeBarrier) {
          while (idleWaiters.length > 0) idleWaiters.shift()();
        }
      }
    }

    function waitUntilIdle() {
      if (queued === 0 && waiting.length === 0 && activeOperations === 0 && !activeBarrier) return Promise.resolve();
      return new Promise((resolve) => idleWaiters.push(resolve));
    }
  }

  write(response) {
    this.output.write(`${JSON.stringify(response)}\n`);
  }
}

function classifyScheduling(request, browser) {
  const method = request?.method;
  if (method === "room.display") return {kind:"read",targetId:"room-shared-display"};
  if (["browser.app.calls", "browser.app.respond", "browser.app.agent"].includes(method)) return { kind: "bridge" };
  if (method === "browser.reconcile" && browser?.canReconcileConcurrently?.(request.params?.viewport, {
    browserBarVisible: request.params?.browser_bar_visible,
    appPanelCssWidth: request.params?.app_panel_css_width,
  })) {
    return { kind: "read" };
  }
  if (["health", "browser.reconcile", "browser.tab", "browser.downloads.configure",
    "browser.downloads.cancel", "browser.permission", "browser.cookies.import",
    "browser.cookies.recover", "shutdown"].includes(method)) return { kind: "barrier" };
  if (["computer.snapshot", "browser.snapshot", "browser.page_display", "browser.popup_region", "browser.wait", "browser.artifact"].includes(method)) return targetScheduling(request, "read");
  if (["browser.action", "browser.navigate", "browser.history", "browser.dialog", "browser.upload"].includes(method)) {
    return targetScheduling(request, "mutation");
  }
  // Unknown or uncertain-scope operations use conservative global barriers.
  return { kind: "barrier" };
}

function targetScheduling(request, kind) {
  const targetId = request.params?.target_id;
  return typeof targetId === "string" && targetId.trim() ? { kind, targetId } : { kind: "barrier" };
}

function successResponse(id, result) {
  return { id, ok: true, result };
}

function errorResponse(id, code, message) {
  return {
    id,
    ok: false,
    error: { code, message },
  };
}

async function runCli() {
  const command = process.argv[2] ?? "stdio";
  if (command !== "stdio") {
    throw new Error("usage: browser-controller.mjs stdio");
  }
  const debuggerEndpoint = process.env.CHARIOX_BROWSER_DEBUGGER_ENDPOINT;
  const uploadRoots = (process.env.CHARIOX_BROWSER_UPLOAD_ROOTS ?? "")
    .split(path.delimiter)
    .filter(Boolean);
  const minimumDownloadFreeBytes = parseMinimumDownloadFreeBytes(
    process.env.CHARIOX_SLICE_MIN_FREE_MB,
  );
  const browser = new BrowserCdpClient({
    applyCanonicalDisplay: managedCanonicalDisplay(),
    ...(debuggerEndpoint ? { debuggerEndpoint } : {}),
    downloadDirectory: process.env.CHARIOX_BROWSER_DOWNLOAD_DIR,
    minimumDownloadFreeBytes,
    uploadRoots,
  });
  await new BrowserControllerStdioServer({ browser }).run();
}

export function parseMinimumDownloadFreeBytes(rawValue) {
  const value = rawValue ?? "256";
  if (!/^[0-9]+$/.test(value)) {
    throw new Error("CHARIOX_SLICE_MIN_FREE_MB must be a non-negative integer");
  }
  const megabytes = Number(value);
  const bytes = megabytes * 1024 * 1024;
  if (!Number.isSafeInteger(megabytes) || !Number.isSafeInteger(bytes)) {
    throw new Error("CHARIOX_SLICE_MIN_FREE_MB is outside the supported range");
  }
  return bytes;
}

const invokedPath = process.argv[1] ? realpathSync(process.argv[1]) : null;
if (invokedPath === realpathSync(fileURLToPath(import.meta.url))) {
  runCli().catch((error) => {
    process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
    process.exitCode = 1;
  });
}
