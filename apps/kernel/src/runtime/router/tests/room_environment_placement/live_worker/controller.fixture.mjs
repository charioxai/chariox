// Run the production Chariox controller. Only external Chromium/CDP responses
// are synthetic; kernel routing, relay encryption and controller stdio are real.
import { appendFileSync, existsSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { createHash } from "node:crypto";
import { deflateSync, crc32 } from "node:zlib";
import { pathToFileURL } from "node:url";
import { runInNewContext } from 'node:vm';
import { fixtureUploadBrowser } from "./upload-browser.fixture.mjs";

const [directory, pidFile] = process.argv.slice(2);
const { BrowserControllerStdioServer } = await import(pathToFileURL(join(directory, "browser-controller.mjs")));
const { BrowserCdpClient, BrowserControllerError } = await import(pathToFileURL(join(directory, "browser-controller-cdp.mjs")));
const { BrowserMemory } = await import(pathToFileURL(join(directory, "browser-memory.mjs")));
// The production supervisor may fence and restart the controller while the
// external browser remains alive. Keep the current generation convenient for
// assertions and retain every PID so cleanup can prove that none leaked.
writeFileSync(pidFile, String(process.pid));
appendFileSync(`${pidFile}s`, `${process.pid}\n`);
const uploadBrowser = await fixtureUploadBrowser(directory, dirname(pidFile));
const stateFile = join(dirname(pidFile), "chromium-state.json");
const actionRequestEvidencePath = join(dirname(pidFile), "controller-action-requests.ndjson");
let state = existsSync(stateFile)
  ? JSON.parse(readFileSync(stateFile, "utf8"))
  : { open: true, saved: false, clickCount: 0, pressed: false, note: "", submitted: null, focused: "worker-save" };
state.clickCount ??= 0;
state.url ??= "https://worker.test/";
state.documentId ??= "worker-document";
state.focusedTarget ??= "worker-tab";
state.history ??= [{ id: 1, url: state.url, title: "Worker browser" }];
state.historyIndex ??= state.history.length - 1;
state.documentSequence ??= 1;
const persist = () => writeFileSync(stateFile, JSON.stringify(state));
const subscribers = new Set();
let actionRequestSequence = 0;
let activeActionRequestRef = null;
const emit = (message) => {
  for (const subscriber of subscribers) subscriber(message);
};
persist();
// MP-08/MP-10/MP-11: synthetic CDP pixels; runtime routing stays production.
const { blackPng } = await import(pathToFileURL(join(directory, "browser-controller-image.mjs")));
// Chrome announces every committed document; the controller's frame-owner cache follows these events.
const announceDocument = () => emit({ method: "Page.frameNavigated", sessionId: "worker-cdp-session", params: { frame: {
  id: "worker-frame", loaderId: state.documentId, url: state.url,
} } });
const chromium = {
  browserInstanceId: "fixture-physical-browser",
  isOpen: () => state.open,
  subscribe(listener) {
    subscribers.add(listener);
    return () => subscribers.delete(listener);
  },
  close: async () => { state.open = false; persist(); },
  async send(method, params = {}, sessionId) {
    // MP-08 / MP-10 / MP-11: native navigation happens independently of reads.
    const externalNavigation = join(dirname(pidFile), "external-browser-navigation");
    if (existsSync(externalNavigation)) {
      const url = readFileSync(externalNavigation, "utf8").trim();
      unlinkSync(externalNavigation);
      if (url.startsWith("https://")) state.url = url;
      state.documentId = `worker-document-${++state.documentSequence}`;
      persist();
      announceDocument();
    }
    // MP-08/MP-10/MP-11: external App renderer fixture; Room transport is real.
    if (existsSync(join(dirname(pidFile), "app-view-mode"))) {
      if (method === "Browser.getWindowForTarget") return { windowId: 7, bounds: { left: 0, top: 0, width: 1280, height: 800, windowState: "normal" } };
      if (method === "Browser.getWindowBounds") return { bounds: { windowState: "fullscreen" } };
      if (["Fetch.enable", "Runtime.addBinding", "Page.addScriptToEvaluateOnNewDocument"].includes(method)) return {};
      if (method === "Target.createTarget") { state.appTarget = true; return { targetId: "worker-app" }; }
      if (method === "Target.attachToTarget" && params.targetId === "worker-app") return { sessionId: "worker-app-session" };
      if (method === "Page.navigate" && sessionId === "worker-app-session") {
        state.appUrl = params.url;
        emit({ method: "Page.frameNavigated", sessionId, params: { frame: { id: "app-frame", loaderId: "app-document", url: params.url } } });
        return {};
      }
      if (method === "Runtime.evaluate" && params.expression.includes("__charioxViewAgent")) {
        writeFileSync(join(dirname(pidFile), "app-handler-started"), "started");
        await new Promise(resolve => setTimeout(resolve, 16000));
        return { result: { value: { ok: true, value: { completed: true } } } };
      }
    }
    switch (method) {
      case "SystemInfo.getProcessInfo": return (await uploadBrowser.ensure()).processInfo;
      case "Target.getTargets": {
        const recoveryScene = join(dirname(pidFile), "recovery-blank-and-app-tabs");
        if (existsSync(recoveryScene)) {
          unlinkSync(recoveryScene);
          state.popup = true;
          state.url = "about:blank";
          state.documentId = `worker-document-${++state.documentSequence}`;
          state.focusedTarget = "worker-tab";
          persist();
          announceDocument();
        }
        // External browser fault: the user can close every page while a
        // browser-owned download continues in the background.
        if (existsSync(join(dirname(pidFile), "close-browser-tabs"))) {
          if (!state.tabsClosed) {
            state.tabsClosed = true;
            for (const targetId of ["worker-tab", ...(state.popup ? ["worker-popup"] : [])]) {
              emit({ method: "Target.targetDestroyed", params: { targetId } });
            }
          }
          return { targetInfos: [] };
        }
        state.tabsClosed = false;
        return { targetInfos: [
        { type: "page", targetId: "worker-tab", url: state.url, title: "Worker browser" },
        ...(state.appTarget ? [{ type: "page", targetId: "worker-app", url: state.appUrl ?? "about:blank", title: "App" }] : []),
        ...(state.popup ? [{ type: "page", targetId: "worker-popup", url: "https://popup.worker.test/", title: "Worker popup" }] : []),
        ] };
      }
      case "Target.attachToTarget": return { sessionId: params.targetId === "worker-popup" ? "worker-popup-session" : "worker-cdp-session" };
      case "Page.getLayoutMetrics": return { cssVisualViewport: { pageX:0, pageY:0, clientWidth:1280, clientHeight:800, scale:1, zoom:1 } };
      // The canonical display measures its native window and content area before it applies a viewport.
      case "Browser.getWindowForTarget": return { windowId: 1, bounds: { left: 0, top: 0, width: 1280, height: 800, windowState: "normal" } };
      case "Page.captureScreenshot": {
        if (!existsSync(join(dirname(pidFile), "large-browser-image"))) return { data: blackPng(1280, 800).toString("base64") };
        // MP-08/MP-10/MP-11: deterministic unprotected RGB pixels with low
        // compressibility, valid PNG chunks/CRCs and canonical dimensions.
        const pixels = Buffer.alloc((1280 * 3 + 1) * 800); let random = 17;
        for (let row = 0; row < 800; row++) for (let column = 1; column <= 1280 * 3; column++) {
          random ^= random << 13; random ^= random >>> 17; random ^= random << 5;
          pixels[row * (1280 * 3 + 1) + column] = random & 255;
        }
        const chunk = (name, body) => {
          const kind = Buffer.from(name), size = Buffer.alloc(4), crc = Buffer.alloc(4);
          size.writeUInt32BE(body.length); crc.writeUInt32BE(crc32(Buffer.concat([kind, body])));
          return Buffer.concat([size, kind, body, crc]);
        };
        const header = Buffer.alloc(13); header.writeUInt32BE(1280); header.writeUInt32BE(800, 4); header[8] = 8; header[9] = 2;
        const bytes = Buffer.concat([Buffer.from([137,80,78,71,13,10,26,10]), chunk("IHDR", header), chunk("IDAT", deflateSync(pixels)), chunk("IEND", Buffer.alloc(0))]);
        writeFileSync(join(dirname(pidFile), "large-browser-image.png"), bytes);
        return { data: bytes.toString("base64") };
      }
      case "Page.getFrameTree": return { frameTree: { frame: {
        id: sessionId === "worker-popup-session" ? "worker-popup-frame" : "worker-frame",
        loaderId: sessionId === "worker-popup-session" ? "worker-popup-document" : state.documentId,
        url: sessionId === "worker-popup-session" ? "https://popup.worker.test/" : state.url,
      } } };
      case "Page.navigate": {
        state.navigateCount = (state.navigateCount ?? 0) + 1;
        state.navigationSession = sessionId;
        state.url = params.url;
        state.documentId = `worker-document-${++state.documentSequence}`;
        state.history.splice(state.historyIndex + 1);
        state.history.push({
          id: Math.max(0, ...state.history.map((entry) => entry.id)) + 1,
          url: state.url,
          title: "Worker browser",
        });
        state.historyIndex = state.history.length - 1;
        persist();
        announceDocument();
        return { frameId: "worker-frame", loaderId: state.documentId };
      }
      case "Page.getNavigationHistory": return {
        currentIndex: state.historyIndex,
        entries: state.history,
      };
      case "Page.navigateToHistoryEntry": {
        const index = state.history.findIndex((entry) => entry.id === params.entryId);
        if (index < 0) throw new Error("unknown worker history entry");
        state.historyIndex = index;
        state.url = state.history[index].url;
        state.documentId = `worker-document-${++state.documentSequence}`;
        persist();
        announceDocument();
        return {};
      }
      case "Page.reload":
        state.reloadCount = (state.reloadCount ?? 0) + 1;
        state.documentId = `worker-document-${++state.documentSequence}`;
        persist();
        announceDocument();
        return {};
      case "Page.createIsolatedWorld": return {
        executionContextId: sessionId === "worker-popup-session" ? 8 : 7,
      };
      case "Runtime.evaluate":
        if (params.expression === 'document.baseURI') return { result: { value: state.url } };
        if (String(params.expression).includes("innerWidth")) return { result: { value: { width: 1280, height: 800 } } };
        return { result: { value:
        state.focusedTarget === (sessionId === "worker-popup-session" ? "worker-popup" : "worker-tab")
      } };
      case "Page.bringToFront":
        if (sessionId !== "worker-popup-session" && sessionId !== "worker-cdp-session") {
          throw new Error(`Unexpected CDP session for Page.bringToFront: ${sessionId}`);
        }
        state.activateCount = (state.activateCount ?? 0) + 1;
        state.focusedTarget = sessionId === "worker-popup-session" ? "worker-popup" : "worker-tab";
        persist();
        return {};
      case "Target.activateTarget":
        state.activateCount = (state.activateCount ?? 0) + 1;
        state.focusedTarget = params.targetId;
        persist();
        return {};
      case "Target.closeTarget":
        if (params.targetId === "worker-popup" && state.popup) {
          state.popup = false;
          state.focusedTarget = "worker-tab";
          persist();
          emit({ method: "Target.targetDestroyed", params: { targetId: "worker-popup" } });
          return { success: true };
        }
        return { success: false };
      case "Accessibility.getFullAXTree": return { nodes: [{
        nodeId: "ax-save", backendDOMNodeId: 103, ignored: false,
        role: { value: "button" }, name: { value: state.submitted === null ? (state.saved ? "Saved on worker" : "Save on worker") : `Submitted: ${state.submitted}` },
        properties: [{ name: "focused", value: { value: state.focused === "worker-save" } }],
      }, {
        nodeId: "ax-note", backendDOMNodeId: 104, ignored: false,
        role: { value: "textbox" }, name: { value: "Worker note" }, value: { value: state.note },
        properties: [{ name: "focused", value: { value: state.focused === "worker-note" } }],
      }] };
      case "DOMSnapshot.captureSnapshot": return {
        strings: ["#document", "BUTTON", "", "Save on worker", state.url, "INPUT", "type", existsSync(join(dirname(pidFile), "secret-input-mode")) ? "password" : "file", "IFRAME", "DIV", "#document-fragment", "open", "https://frame.worker.test/", "worker-frame", "worker-child-frame"],
        documents: [{ documentURL: 4, frameId: 13, nodes: {
          parentIndex: [-1, 0, 0, 0, 0, 4, 5], nodeType: [9, 1, 1, 1, 1, 11, 1], nodeName: [0, 1, 5, 8, 9, 10, 1],
          nodeValue: [2, 3, 2, 2, 2, 2, 2], backendNodeId: [100, 103, 104, 105, 106, 107, 108], attributes: [[], [], [6, 7], [], [], [], []],
          contentDocumentIndex: { index: [3], value: [1] },
          shadowRootType: { index: [5], value: [11] },
        }, layout: { nodeIndex: [1, 2, 3, 4, 5, 6], bounds: [[10, 20, 100, 30], [10, 60, 100, 30], [10, 100, 200, 80], [230, 100, 200, 80], [230, 100, 200, 80], [240, 110, 100, 30]] } }, {
          documentURL: 12, frameId: 14, nodes: {
            parentIndex: [-1, 0], nodeType: [9, 1], nodeName: [0, 1],
            nodeValue: [2, 2], backendNodeId: [200, 201], attributes: [[], []],
          }, layout: { nodeIndex: [1], bounds: [[20, 110, 100, 30]] },
        }],
      };
      case "DOM.getDocument": return {root:{nodeId:1}};
      case "DOM.querySelector": if (params.selector === 'body') return {nodeId:2}; throw new Error('unexpected fixture selector');
      case "DOM.describeNode": return {node:{backendNodeId:109}};
      case "DOM.resolveNode": {
        if (![109, 103, 104, 108, 201].includes(params.backendNodeId)) throw new Error("wrong worker node");
        const objectId = new Map([
          [109, "worker-body"], [103, "worker-save"], [104, "worker-note"],
          [108, "worker-shadow"], [201, "worker-frame"],
        ]).get(params.backendNodeId);
        return { object: { objectId } };
      }
      case "Runtime.callFunctionOn": {
        if (params.functionDeclaration.includes('function bindVerificationInput')) return {result:{objectId:'verification-cleanup'}};
        if (params.objectId === 'verification-cleanup') return {result:{value:null}};
        if (String(params.objectId).startsWith('card-resolver:')) return {result:{objectId:params.objectId.slice(14)}};
        if (params.functionDeclaration.includes('function trackCardElement')) return {result:{objectId:`card-resolver:${params.objectId}`}};
        // Only external page/CDP replies are synthetic. The production card geometry function runs unchanged.
        if (params.functionDeclaration.includes('function watchBox') || params.functionDeclaration.includes("document.elementFromPoint")) {
          const document = {querySelectorAll:()=>[],elementFromPoint:()=>null};
          const node = {isConnected:true,ownerDocument:document,innerText:state.note,localName:'button',querySelector:()=>null,
            getBoundingClientRect:()=>params.objectId === 'worker-body' ? ({left:0,top:0,right:1280,bottom:800}) : ({left:10,top:20,right:110,bottom:50})};
          const context = {document,innerWidth:1280,innerHeight:800,setTimeout,clearTimeout,
            requestAnimationFrame:callback=>setTimeout(callback,5),cancelAnimationFrame:clearTimeout};
          const value = await runInNewContext(`(${params.functionDeclaration})`,context).call(node,
            params.arguments?.[0]?.value ?? null, params.arguments?.[1]?.value ?? null,
            params.arguments?.[2]?.objectId ? ()=>node : undefined);
          return {result:{value:JSON.parse(JSON.stringify(value))}};
        }
        if (!["worker-save", "worker-note", "worker-shadow", "worker-frame"].includes(params.objectId)) throw new Error("wrong worker object");
        if (params.functionDeclaration.includes('return "detached"') && params.functionDeclaration.includes('this.type')) {
          if (existsSync(join(dirname(pidFile), "hold-upload"))) {
            writeFileSync(join(dirname(pidFile), "upload-pending"), "file input inspection pending");
            while (existsSync(join(dirname(pidFile), "hold-upload"))) {
              await new Promise(resolve => setTimeout(resolve, 5));
            }
          }
          return { result: { value: params.objectId === "worker-note" ? "file" : "invalid" } };
        }
        // External page fault injection: keep the button disabled until the
        // test releases it. No Chariox state or controller behavior is mocked.
        if ((params.objectId === "worker-save" && existsSync(join(dirname(pidFile), "hold-click"))) ||
            (params.objectId === "worker-note" && existsSync(join(dirname(pidFile), "hold-fill")))) {
          appendFileSync(actionRequestEvidencePath, `${JSON.stringify({
            event: "fixture_actionability_wait",
            request_ref: activeActionRequestRef,
            object_id: params.objectId,
            state: "disabled",
          })}\n`);
          return { result: { value: { state: "disabled" } } };
        }
        if (params.functionDeclaration.includes("function(text, append, expectedDocumentUrl, submit")) {
          const [text, , expectedDocumentUrl] = params.arguments.map(argument => argument.value);
          if (state.url !== expectedDocumentUrl) return { result: { value: { ok: false, reason: "target_url_changed" } } };
          if (params.objectId !== "worker-note" || !existsSync(join(dirname(pidFile), "secret-input-mode"))) {
            return { result: { value: { ok: false, reason: "target_not_masked" } } };
          }
          // Acknowledge the external DOM value setter without retaining input.
          state.secretInputMatches = text === "home-room-vault-regression-value";
          state.secretInputCount = (state.secretInputCount ?? 0) + 1;
          persist();
          return { result: { value: { ok: true } } };
        }
        // The Vault fill-target state probe: the field exists, is editable and holds what the fill set.
        if (params.functionDeclaration.includes("unprovedPaint")) {
          return { result: { value: {
            exists: true, editable: params.objectId === "worker-note", unprovedPaint: false, contenteditable: false,
            changed: false, password: false, textShadow: "none",
            value: state.secretInputMatches ? "home-room-vault-regression-value" : "",
          } } };
        }
        if (params.functionDeclaration.includes("requestSubmit")) {
          state.submitted = state.note;
          persist();
          return { result: { value: { ok: true } } };
        }
        if (params.functionDeclaration.includes("this.focus()")) {
          state.focused = params.objectId;
          if (state.focused === "worker-note" && params.arguments?.[0]?.value) state.note = "";
          persist();
          return { result: { value: { ok: true } } };
        }
        const y = new Map([
          ["worker-save", 35], ["worker-note", 75],
          ["worker-frame", 125], ["worker-shadow", 165],
        ]).get(params.objectId);
        return { result: { value: { state: "ready", x: 60, y, width: 100, height: 30, editable: params.objectId === "worker-note" } } };
      }
      case "Input.insertText": {
        if (state.focused !== "worker-note") throw new Error("worker input is not focused");
        state.note += params.text;
        persist();
        return {};
      }
      case "Runtime.releaseObject":
        if (existsSync(join(dirname(pidFile), "hold-release"))) {
          writeFileSync(join(dirname(pidFile), "release-pending"), "external browser cleanup pending");
        }
        while (existsSync(join(dirname(pidFile), "hold-release"))) {
          await new Promise(resolve => setTimeout(resolve, 10));
        }
        return {};
      case "Input.dispatchMouseEvent": {
        if (params.x !== 60 || ![35, 125, 165].includes(params.y)) throw new Error("wrong click coordinates");
        if (params.type === "mousePressed") state.pressed = true;
        if (params.type === "mouseReleased" && state.pressed) {
          if (params.y === 35) state.saved = true;
          if (params.y === 125) state.frameClicked = true;
          if (params.y === 165) {
            state.shadowClicked = true;
            if (!state.popup) {
              state.popup = true;
              emit({
                method: "Target.targetCreated",
                params: { targetInfo: {
                  type: "page", targetId: "worker-popup",
                  url: "https://popup.worker.test/?secret=must-not-cross-relay",
                } },
              });
            }
          }
          state.clickCount += 1;
          state.submitted = null;
          state.pressed = false;
        }
        persist();
        return {};
      }
      case "Page.handleJavaScriptDialog":
        state.dialogCount = (state.dialogCount ?? 0) + 1;
        emit({ method: "Page.javascriptDialogOpening", sessionId, params: {
          type: "prompt", message: "must-not-cross-relay", defaultPrompt: "must-not-cross-relay",
        } });
        state.dialog = params;
        persist();
        emit({ method: "Page.javascriptDialogClosed", sessionId, params: {
          result: params.accept === true, userInput: params.promptText,
        } });
        return {};
      case "Browser.setDownloadBehavior":
        state.downloadConfigureCount = (state.downloadConfigureCount ?? 0) + 1;
        state.downloads = params;
        persist();
        emit({ method: "Browser.downloadWillBegin", params: {
          frameId: "worker-frame", guid: "worker-download",
          url: "https://worker.test/report?secret=must-not-cross-relay",
          suggestedFilename: "report.txt",
        } });
        emit({ method: "Browser.downloadProgress", params: {
          guid: "worker-download", state: "completed", receivedBytes: 12, totalBytes: 12,
        } });
        emit({ method: "Browser.downloadWillBegin", params: {
          frameId: "worker-frame", guid: "worker-active-download", url: "https://worker.test/large", suggestedFilename: "large.txt",
        } });
        return {};
      case "Browser.cancelDownload":
        if (params.guid !== "worker-active-download") throw new Error("wrong active download");
        state.canceledDownload = params.guid;
        persist();
        emit({ method: "Browser.downloadProgress", params: { guid: params.guid, state: "canceled", receivedBytes: 4, totalBytes: 100 } });
        return {};
      case "DOM.setFileInputFiles": state.uploadCount = (state.uploadCount ?? 0) + 1; state.upload = { backendNodeId: params.objectId === "worker-note" ? 104 : params.backendNodeId, fileCount: params.files.length, receipts: params.files.map(file => {
        const bytes = readFileSync(file);
        return { filename: basename(file), size_bytes: bytes.length, sha256: createHash("sha256").update(bytes).digest("hex") };
      }) }; persist(); return {};
      case "Browser.setPermission":
        state.permissionCount = (state.permissionCount ?? 0) + 1;
        state.permission = params;
        persist();
        if (existsSync(join(dirname(pidFile), "quiet-permission-events"))) return {};
        emit({ method: "Runtime.consoleAPICalled", sessionId: "worker-cdp-session", params: {
          type: "warning", args: [{ value: "must-not-cross-relay" }],
        } });
        emit({ method: "Network.requestWillBeSent", sessionId: "worker-cdp-session", params: {
          requestId: "worker-request", type: "Fetch",
          request: {
            method: "POST",
            url: "https://worker.test/api?secret=must-not-cross-relay",
            headers: { authorization: "Bearer must-not-cross-relay" },
            postData: "must-not-cross-relay",
          },
        } });
        emit({ method: "Network.responseReceived", sessionId: "worker-cdp-session", params: {
          requestId: "worker-request", type: "Fetch",
          response: {
            status: 204,
            url: "https://worker.test/api?secret=must-not-cross-relay",
            mimeType: "application/json",
          },
        } });
        // The announced document is the one the frame tree reports next.
        state.documentId = "worker-navigation-document";
        persist();
        emit({ method: "Page.frameNavigated", sessionId: "worker-cdp-session", params: { frame: {
          id: "worker-frame", loaderId: "worker-navigation-document",
          url: "https://worker.test/next?secret=must-not-cross-relay",
        } } });
        emit({ method: "Page.domContentEventFired", sessionId: "worker-cdp-session", params: {} });
        emit({ method: "Page.loadEventFired", sessionId: "worker-cdp-session", params: {} });
        return {};
      case "Target.setDiscoverTargets":
      case "Target.setAutoAttach":
      case "Target.detachFromTarget":
      case "Page.enable":
      case "Page.setLifecycleEventsEnabled":
      case "Runtime.enable":
      case "Runtime.addBinding":
      case "Page.addScriptToEvaluateOnNewDocument":
      case "Network.enable":
      case "Inspector.enable":
      case "Emulation.setDeviceMetricsOverride":
      case "Emulation.clearDeviceMetricsOverride":
      case "Emulation.setVisibleSize": return {};
      default: throw new Error(`Unexpected CDP command: ${method}`);
    }
  },
};
const browser = new BrowserCdpClient({
    connectionFactory: async () => chromium,
    // Keep synthetic-CDP routing tests independent of host runner RAM swings;
    // browser_memory_pressure itself is verified in browser-memory.test.mjs.
    memory: new BrowserMemory({ availableMemory: () => 2 * 1024 * 1024 * 1024 }),
    applyCanonicalDisplay: async () => {
      if (existsSync(join(dirname(pidFile), "unavailable-canonical-capture"))) {
        throw new BrowserControllerError("viewport_apply_failed", "canonical physical display apply failed");
      }
    },
    downloadDirectory: join(dirname(pidFile), "downloads"),
    uploadRoots: [dirname(pidFile)],
    stageUploads: uploadBrowser.stageUploads,
});
const performBrowserAction = browser.performAction.bind(browser);
browser.performAction = async (request, options = {}) => {
  const requestRef = `${process.pid}-${++actionRequestSequence}`;
  const evidence = {
    request_ref: requestRef,
    method: "browser.action",
    target_id: request?.target_id,
    document_id: request?.document_id,
    node_ref: request?.node_ref,
    action_kind: request?.action?.kind,
  };
  const record = (event, errorCode) => appendFileSync(actionRequestEvidencePath, `${JSON.stringify({
    ...evidence,
    event,
    ...(errorCode ? { error_code: errorCode } : {}),
  })}\n`);
  const previousRequestRef = activeActionRequestRef;
  activeActionRequestRef = requestRef;
  record("controller_request_entered");
  try {
    // Test-only fault: the page replaced the element the caller names.
    if (existsSync(join(dirname(pidFile), "stale-element"))) {
      throw new BrowserControllerError("stale_element_reference", "the element is stale; read the page again");
    }
    const result = await performBrowserAction(request, options);
    record("controller_request_completed");
    return result;
  } catch (error) {
    record("controller_request_failed", error?.code ?? "unknown");
    throw error;
  } finally {
    activeActionRequestRef = previousRequestRef;
  }
};
// This fixture supplies the worker observation that a real slice controller
// obtains from its own namespace. It is deliberately test-only: production
// BrowserControllerStdioServer uses browser-controller-resources.mjs to scan
// the worker's actual /proc and profile identities.
const fixtureResourceInventory = async () => ({
  browser_ids: ["browser-pid-fixture"],
  profile_ids: ["profile-sha256-fixture"],
});
const uploadFiles = browser.uploadFiles.bind(browser);
browser.uploadFiles = async (request, options = {}) => {
  Object.assign(chromium, await uploadBrowser.ensure());
  const observedAbort = () => writeFileSync(join(dirname(pidFile), "upload-cancel-observed"), "cancel observed");
  options.signal?.addEventListener("abort", observedAbort, { once: true });
  try { return await uploadFiles(request, options); }
  finally { options.signal?.removeEventListener("abort", observedAbort); }
};
for (const [scope, methods] of [
  ["configuration", ["configureDownloads", "setPermission"]],
  ["lifecycle", ["manageTab", "navigate", "manageHistory", "handleDialog"]],
]) for (const method of methods) {
  const configure = browser[method].bind(browser);
  browser[method] = async (request, options = {}) => {
    const root = dirname(pidFile);
    const observedAbort = () => writeFileSync(join(root, `${scope}-cancel-observed`), "cancel observed");
    options.signal?.addEventListener("abort", observedAbort, { once: true });
    try {
      if (existsSync(join(root, `hold-${scope}`))) {
        writeFileSync(join(root, `${scope}-pending`), "pending");
        while (existsSync(join(root, `hold-${scope}`))) await new Promise((resolve) => setTimeout(resolve, 5));
      }
      return await configure(request, options);
    } finally { options.signal?.removeEventListener("abort", observedAbort); }
  };
}
const reconcile = browser.reconcile.bind(browser);
browser.reconcile = async (...args) => {
  const root = dirname(pidFile);
  if (existsSync(join(root, "hold-room-read-reconcile"))) {
    writeFileSync(join(root, "room-read-reconcile-pending"), "pending");
    while (existsSync(join(root, "hold-room-read-reconcile"))) await new Promise(resolve => setTimeout(resolve, 5));
  }
  return reconcile(...args);
};
await new BrowserControllerStdioServer({ browser, resourceInventory: fixtureResourceInventory }).run();
