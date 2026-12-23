// VAUDIT S3: read a secret a page shows (a revealed API key, a webhook signing
// secret, a value a copy button puts on the clipboard) for the kernel's Vault.
// The value goes back to the kernel only; it never appears in an error.
import { randomUUID } from "node:crypto";
import { assertCurrentDocument, assertNotCancelled, BrowserActionError, resolveBackendNode } from "./browser-controller-actions.mjs";
import { redactObservation } from "./browser-controller-snapshot.mjs";

const VALUE_LIMIT = 16 * 1024;
// A QR code is read from a picture of its element: the kernel decodes it and
// the picture of a page element is not a secret.
const QR_IMAGE_LIMIT = 4 * 1024 * 1024;
const QR_MIN_SIDE_PX = 400;
const QR_MAX_SCALE = 4;
const POLL_INTERVAL_MS = 100;

// MP-08/MP-10/MP-11: closed set of fixed capture refusals that may cross the
// host boundary to guide the agent; page text, URLs and secrets never appear.
const PUBLIC_CAPTURE_REASONS = new Map([
  ["browser_capture_empty", new Set([
    "the copy button put no text on the clipboard; point at the button that copies the secret",
    "the element showed no new value; pass the reveal button as reveal_node_ref or point at the element that holds the value",
  ])],
  ["browser_capture_too_long", new Set([
    "the captured value is longer than 16 KiB",
  ])],
  ["browser_capture_failed", new Set([
    "the QR image could not be captured",
    "the element could not be read",
    "the copy button could not be clicked; scroll it into view or take a fresh snapshot",
    "the reveal button could not be clicked; scroll it into view or take a fresh snapshot",
  ])],
  ["browser_secret_target_changed", new Set([
    "the page changed before capture; observe it again",
  ])],
  ["browser_action_invalid", new Set([
    "capture read must be node, clipboard or qr",
    "qr capture reads node_ref (the QR image) as shown; omit reveal_node_ref",
    "clipboard capture clicks node_ref (the copy button) itself; omit reveal_node_ref",
    "capture requires the observed document URL",
    "the element has no visible box; point node_ref at the QR image",
    "capture requires a top-level page node_ref from a fresh snapshot",
  ])],
]);
const trustedCaptureFailures = new WeakSet();

export function publicCaptureFailure(error) {
  if (!trustedCaptureFailures.has(error)) return null;
  if (!PUBLIC_CAPTURE_REASONS.get(error?.code)?.has(error?.message)) return null;
  return { code: error.code, message: error.message };
}

export async function captureBrowserValue({
  connection,
  sessionId,
  targetId,
  documentId,
  nodeRef,
  revealNodeRef = null,
  read = "node",
  expectedDocumentUrl,
  click,
  timeoutMs = 10_000,
  signal,
  now = Date.now,
  sleep,
}) {
  assertNotCancelled(signal);
  const backendNodeId = backendNode(nodeRef);
  if (revealNodeRef !== null) backendNode(revealNodeRef);
  if (read !== "node" && read !== "clipboard" && read !== "qr") throw invalid("capture read must be node, clipboard or qr");
  if (read === "qr" && revealNodeRef !== null) throw invalid("qr capture reads node_ref (the QR image) as shown; omit reveal_node_ref");
  if (read === "clipboard" && revealNodeRef !== null) {
    throw invalid("clipboard capture clicks node_ref (the copy button) itself; omit reveal_node_ref");
  }
  if (typeof expectedDocumentUrl !== "string" || !expectedDocumentUrl) throw invalid("capture requires the observed document URL");
  await assertCurrentDocument(connection, sessionId, targetId, documentId);
  if (read === "qr") return captureQrImage(connection, sessionId, backendNodeId);
  const poll = async (sample) => {
    const startedAt = now();
    while (true) {
      assertNotCancelled(signal);
      const value = await sample();
      if (value) {
        if (value.length > VALUE_LIMIT) throw captureFailure("browser_capture_too_long", "the captured value is longer than 16 KiB");
        return value;
      }
      if (now() - startedAt >= timeoutMs) {
        throw captureFailure(
          "browser_capture_empty",
          read === "clipboard"
            ? "the copy button put no text on the clipboard; point at the button that copies the secret"
            : "the element showed no new value; pass the reveal button as reveal_node_ref or point at the element that holds the value",
        );
      }
      await waitInterval(POLL_INTERVAL_MS, signal, sleep);
    }
  };
  const clickTarget = async (ref, role) => {
    try {
      await click(ref);
    } catch (error) {
      if (error?.code === "browser_action_timeout") {
        throw captureFailure(
          "browser_capture_failed",
          role === "copy"
            ? "the copy button could not be clicked; scroll it into view or take a fresh snapshot"
            : "the reveal button could not be clicked; scroll it into view or take a fresh snapshot",
        );
      }
      throw error;
    }
  };
  if (read === "clipboard") {
    const slot = `__charioxCapture${randomUUID().replaceAll("-", "")}`;
    await callOnNode(connection, sessionId, backendNodeId, false, INSTALL_CLIPBOARD_RECORDER, [slot, expectedDocumentUrl]);
    try {
      await clickTarget(nodeRef, "copy");
      return await poll(() => evalMainWorld(connection, sessionId, `(() => {
        if (globalThis.location?.href !== ${JSON.stringify(expectedDocumentUrl)}) return { changed: true };
        return { value: globalThis[${JSON.stringify(slot)}]?.text ?? null };
      })()`));
    } finally {
      await connection.send("Runtime.evaluate", {
        expression: `globalThis[${JSON.stringify(slot)}]?.restore(); true`,
        returnByValue: true,
        awaitPromise: false,
      }, sessionId).catch(() => {});
    }
  }
  const shown = () => callOnNode(connection, sessionId, backendNodeId, true, READ_NODE_VALUE, [expectedDocumentUrl]);
  const before = revealNodeRef === null ? null : await shown();
  if (revealNodeRef !== null) await clickTarget(revealNodeRef, "reveal");
  return poll(async () => {
    const value = await shown();
    return value && value !== before ? value : null;
  });
}

/** Returns the element as a base64 PNG, scaled up so a small code keeps its modules legible. */
async function captureQrImage(connection, sessionId, backendNodeId) {
  await connection.send("DOM.scrollIntoViewIfNeeded", { backendNodeId }, sessionId).catch(() => {});
  const box = await connection.send("DOM.getBoxModel", { backendNodeId }, sessionId).catch(() => null);
  const quad = box?.model?.border;
  if (!Array.isArray(quad) || quad.length !== 8) throw invalid("the element has no visible box; point node_ref at the QR image");
  const xs = [0, 2, 4, 6].map((i) => quad[i]), ys = [1, 3, 5, 7].map((i) => quad[i]);
  const width = Math.max(...xs) - Math.min(...xs), height = Math.max(...ys) - Math.min(...ys);
  if (!(width >= 1 && height >= 1)) throw invalid("the element has no visible box; point node_ref at the QR image");
  const { cssVisualViewport } = await connection.send("Page.getLayoutMetrics", {}, sessionId);
  const scale = Math.min(QR_MAX_SCALE, Math.max(1, Math.ceil(QR_MIN_SIDE_PX / Math.min(width, height))));
  const shot = await connection.send("Page.captureScreenshot", {
    format: "png", fromSurface: true, captureBeyondViewport: false,
    clip: { x: Math.min(...xs) + cssVisualViewport.pageX, y: Math.min(...ys) + cssVisualViewport.pageY, width, height, scale },
  }, sessionId);
  if (typeof shot?.data !== "string" || shot.data.length > QR_IMAGE_LIMIT * 1.4) {
    throw captureFailure("browser_capture_failed", "the QR image could not be captured");
  }
  return shot.data;
}

// Isolated world: page script cannot observe or change what the kernel reads.
const READ_NODE_VALUE = `function(expectedDocumentUrl) {
  const view = this.ownerDocument?.defaultView;
  if (!view || view.location.href !== expectedDocumentUrl) return { changed: true };
  const field = this.localName === "input" || this.localName === "textarea";
  return { value: field ? String(this.value ?? "") : String(this.innerText ?? this.textContent ?? "").trim() };
}`;

// Main world: the page's own copy handler calls navigator.clipboard.writeText
// or fills the copy event. Record the first text; the page still sees success.
const INSTALL_CLIPBOARD_RECORDER = `function(slot, expectedDocumentUrl) {
  const view = this.ownerDocument?.defaultView;
  if (!view || view.location.href !== expectedDocumentUrl) return { changed: true };
  const clipboard = view.navigator.clipboard;
  const original = clipboard?.writeText;
  const own = !!clipboard && Object.prototype.hasOwnProperty.call(clipboard, "writeText");
  const state = { text: null };
  const record = (text) => { if (state.text === null && typeof text === "string" && text.trim()) state.text = text.trim(); };
  if (typeof original === "function") {
    // The system clipboard may refuse an unfocused page; the copy itself succeeded for the kernel.
    clipboard.writeText = function(text) {
      record(String(text));
      Promise.resolve().then(() => original.call(clipboard, text)).catch(() => undefined);
      return Promise.resolve();
    };
  }
  const onCopy = (event) => {
    let active = view.document.activeElement;
    while (active?.shadowRoot?.activeElement) active = active.shadowRoot.activeElement;
    const field = active && typeof active.selectionStart === "number" ? active.value.slice(active.selectionStart, active.selectionEnd) : "";
    record(event.clipboardData?.getData("text/plain") || field || String(view.getSelection?.() ?? ""));
  };
  view.addEventListener("copy", onCopy);
  Object.defineProperty(view, slot, { configurable: true, value: {
    get text() { return state.text; },
    restore() {
      if (typeof original === "function") { if (own) clipboard.writeText = original; else delete clipboard.writeText; }
      view.removeEventListener("copy", onCopy);
      delete view[slot];
    },
  } });
  return { value: true };
}`;

// The kernel binds a capture or fill to the document URL it observed, and that observation has
// protected text redacted. The page compares its real URL, so a protected word inside the URL
// (a generic label, or a key in a query) would make every bind fail.
/** Returns the node's real document URL when it is the one the kernel observed, else `observed` unchanged. */
export async function realUrlOfObserved(connection, sessionId, nodeRef, observed, protectedValues) {
  const match = /^backend:([1-9][0-9]*)$/.exec(String(nodeRef));
  if (!match || typeof observed !== "string" || !protectedValues.size) return observed;
  let objectId;
  try {
    objectId = await resolveBackendNode(connection, sessionId, Number(match[1]), true);
    const response = await connection.send("Runtime.callFunctionOn", {
      objectId,
      functionDeclaration: "function() { return this.ownerDocument?.defaultView?.location.href ?? null; }",
      returnByValue: true,
    }, sessionId);
    const href = response?.result?.value;
    return typeof href === "string" && redactObservation(href, protectedValues) === observed ? href : observed;
  } catch {
    // An unreachable node fails the action's own check with the usual stale-element error.
    return observed;
  } finally {
    if (objectId) await connection.send("Runtime.releaseObject", { objectId }, sessionId).catch(() => {});
  }
}

async function evalMainWorld(connection, sessionId, expression) {
  const response = await connection.send("Runtime.evaluate", {
    expression,
    returnByValue: true,
    awaitPromise: false,
  }, sessionId);
  // Page exception text can quote the secret: report a fixed reason only.
  if (response?.exceptionDetails) throw captureFailure("browser_capture_failed", "the element could not be read");
  const result = response?.result?.value;
  if (result?.changed === true) throw captureFailure("browser_secret_target_changed", "the page changed before capture; observe it again");
  return result && typeof result === "object" && "value" in result ? result.value : result;
}

async function waitInterval(milliseconds, signal, sleep) {
  assertNotCancelled(signal);
  if (!signal) {
    if (sleep) { await sleep(milliseconds); return; }
    await new Promise((resolve) => setTimeout(resolve, milliseconds));
    return;
  }
  if (!sleep) {
    await new Promise((resolve) => {
      const finish = () => {
        clearTimeout(timer);
        signal.removeEventListener("abort", finish);
        resolve();
      };
      const timer = setTimeout(finish, milliseconds);
      signal.addEventListener("abort", finish, { once: true });
    });
    assertNotCancelled(signal);
    return;
  }
  await new Promise((resolve, reject) => {
    const onAbort = () => resolve();
    signal.addEventListener("abort", onAbort, { once: true });
    Promise.resolve(sleep(milliseconds)).then(
      () => { signal.removeEventListener("abort", onAbort); resolve(); },
      (error) => { signal.removeEventListener("abort", onAbort); reject(error); },
    );
  });
  assertNotCancelled(signal);
}

async function callOnNode(connection, sessionId, backendNodeId, isolated, functionDeclaration, args) {
  const objectId = await resolveBackendNode(connection, sessionId, backendNodeId, isolated);
  try {
    const response = await connection.send("Runtime.callFunctionOn", {
      objectId,
      functionDeclaration,
      arguments: args.map((value) => ({ value })),
      returnByValue: true,
      awaitPromise: false,
    }, sessionId);
    // Page exception text can quote the secret: report a fixed reason only.
    if (response?.exceptionDetails) throw captureFailure("browser_capture_failed", "the element could not be read");
    const result = response?.result?.value;
    if (result?.changed === true) throw captureFailure("browser_secret_target_changed", "the page changed before capture; observe it again");
    return result && typeof result === "object" && "value" in result ? result.value : result;
  } finally {
    await connection.send("Runtime.releaseObject", { objectId }, sessionId).catch(() => {});
  }
}

function backendNode(nodeRef) {
  if (typeof nodeRef !== "string" || !/^backend:[1-9][0-9]*$/.test(nodeRef)) {
    throw invalid("capture requires a top-level page node_ref from a fresh snapshot");
  }
  return Number(nodeRef.slice("backend:".length));
}

function captureFailure(code, message) {
  if (!PUBLIC_CAPTURE_REASONS.get(code)?.has(message)) {
    throw new TypeError(`Unknown public capture refusal: ${code}`);
  }
  const error = new BrowserActionError(code, message);
  trustedCaptureFailures.add(error);
  return error;
}

function invalid(message) {
  return captureFailure("browser_action_invalid", message);
}
