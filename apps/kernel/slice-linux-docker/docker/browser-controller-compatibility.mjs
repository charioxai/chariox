// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { assertNotCancelled } from "./browser-controller-actions.mjs";

const MIN_WAIT_TIMEOUT_MS = 100;
const MAX_WAIT_TIMEOUT_MS = 5_000;
const DEFAULT_WAIT_TIMEOUT_MS = 5_000;
const WAIT_POLL_INTERVAL_MS = 50;
const MAX_SELECTOR_BYTES = 8_192;
const MAX_URL_BYTES = 8_192;

export class BrowserCompatibilityError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "BrowserCompatibilityError";
    this.code = code;
  }
}

/** Chrome answers Page.navigate once the page's server did: past the request limit the page is still loading, nothing failed. */
export const navigationStillLoading = error => error?.code === "browser_cdp_timeout"
  && /^browser CDP method Page\.navigate timed out/.test(error.message);

/** Sends an address and returns whether its server still owes the answer. */
export async function sendNavigation(connection, url, sessionId) {
  try { await connection.send("Page.navigate", { url }, sessionId); return { still_loading: false }; }
  catch (error) { if (!navigationStillLoading(error)) throw error; return { still_loading: true }; }
}

export function classifyNavigationLoadError({ errorText, httpStatus, statusText, url } = {}) {
  const cleanUrl = typeof url === "string" ? url : "";
  const err = typeof errorText === "string" ? errorText.trim() : "";
  const status = Number.isInteger(httpStatus) ? httpStatus : null;
  const sText = typeof statusText === "string" ? statusText.trim() : "";
  if (err) {
    let kind = "network";
    if (/ERR_NAME_NOT_RESOLVED|ERR_DNS_|ERR_NAME_RESOLUTION_FAILED/i.test(err)) kind = "dns";
    else if (/ERR_HTTP_RESPONSE_CODE_FAILURE/i.test(err)) kind = "http";
    else if (/ERR_CERT_|ERR_SSL_|ERR_TLS_|ERR_INSECURE_RESPONSE/i.test(err)) kind = "tls";
    else if (/ERR_CONNECTION_|ERR_TIMED_OUT|ERR_ADDRESS_UNREACHABLE|ERR_INTERNET_DISCONNECTED|ERR_NETWORK_|ERR_EMPTY_RESPONSE|ERR_SOCKET_|ERR_PROXY_|ERR_TUNNEL_/i.test(err)) kind = "connection";
    const statusSuffix = status && status >= 400 ? ` (HTTP ${status}${sText ? ` ${sText}` : ""})` : "";
    return {
      kind,
      error_text: err,
      ...(status && status >= 400 ? { http_status: status } : {}),
      ...(status && status >= 400 && sText ? { status_text: sText } : {}),
      ...(cleanUrl ? { url: cleanUrl } : {}),
      message: `Page failed to load (${err})${statusSuffix}${cleanUrl ? `: ${cleanUrl}` : ""}`,
    };
  }
  if (status && status >= 400) {
    return {
      kind: "http",
      http_status: status,
      ...(sText ? { status_text: sText } : {}),
      ...(cleanUrl ? { url: cleanUrl } : {}),
      message: `Page returned HTTP ${status}${sText ? ` ${sText}` : ""}${cleanUrl ? `: ${cleanUrl}` : ""}`,
    };
  }
  return null;
}

export async function navigateBrowser({
  connection,
  sessionId,
  targetId,
  documentId,
  url,
  signal,
  skipDocumentCheck = false,
  reportLoadError = false,
  getDocumentHttpStatus = null,
  onNavigationStarted = null,
  loaderWaitMs = null,
  timeoutMs = undefined,
}) {
  assertNotCancelled(signal);
  const normalizedUrl = normalizeNavigationUrl(url);
  if (!skipDocumentCheck) await assertCurrentDocument(connection, sessionId, targetId, documentId);
  assertNotCancelled(signal);
  const callerTimeoutMs = timeoutMs === undefined ? (connection.requestTimeoutMs ?? 5000) : timeoutMs;
  const keepReply = typeof onNavigationStarted === "function"
    && Number.isFinite(loaderWaitMs)
    && callerTimeoutMs !== null
    && loaderWaitMs > callerTimeoutMs;
  let result;
  if (keepReply) {
    // Row 2660: keep Page.navigate's CDP reply tracked through the playback grant window even if
    // the caller times out early as still_loading, so a slow server's late loaderId still binds.
    let callerCancelled = false;
    const navPromise = connection.send(
      "Page.navigate",
      { url: normalizedUrl },
      sessionId,
      { timeoutMs: loaderWaitMs },
    );
    navPromise.then(reply => {
      if (!callerCancelled && reply?.isDownload !== true && !reply?.errorText && typeof reply?.loaderId === "string" && reply.loaderId) {
        onNavigationStarted(reply.loaderId);
      }
    }, () => {});
    let timer = null;
    let onAbort = null;
    try {
      result = await Promise.race([
        navPromise,
        new Promise((_, reject) => {
          timer = setTimeout(() => {
            reject(new BrowserCompatibilityError(
              "browser_cdp_timeout",
              `browser CDP method Page.navigate timed out after ${callerTimeoutMs}ms`,
            ));
          }, callerTimeoutMs);
          if (signal) {
            onAbort = () => {
              callerCancelled = true;
              reject(new BrowserCompatibilityError("browser_action_cancelled", "browser action was cancelled"));
            };
            if (signal.aborted) onAbort();
            else signal.addEventListener("abort", onAbort, { once: true });
          }
        }),
      ]);
    } finally {
      clearTimeout(timer);
      if (signal && onAbort) signal.removeEventListener("abort", onAbort);
    }
  } else {
    result = await connection.send(
      "Page.navigate",
      { url: normalizedUrl },
      sessionId,
      timeoutMs === undefined ? undefined : { timeoutMs },
    );
  }
  // An attachment keeps the current document; Chrome reports ERR_ABORTED with isDownload.
  if (result?.isDownload === true) return { target_id: targetId, document_id: documentId, url: normalizedUrl, download_started: true };
  if (!keepReply && typeof result?.loaderId === "string" && result.loaderId) onNavigationStarted?.(result.loaderId);
  // Chrome shows an error page for a failed load (an HTTP error without a body, an unknown host): that is the page now.
  // An aborted load keeps the current document and stays a failure.
  const hasErrorText = typeof result?.errorText === "string" && result.errorText.length > 0;
  if (hasErrorText && !await committedErrorPage(connection, sessionId, result.loaderId)) {
    throw new BrowserCompatibilityError(
      "browser_navigation_failed",
      `browser navigation failed: ${result.errorText}`,
    );
  }
  if (typeof result?.loaderId !== "string" || !result.loaderId) {
    throw new BrowserCompatibilityError(
      "browser_navigation_identity_missing",
      "browser navigation did not return a document identity",
    );
  }
  let loadError = null;
  if (reportLoadError) {
    const http = typeof getDocumentHttpStatus === "function" ? getDocumentHttpStatus(result.loaderId) : null;
    loadError = classifyNavigationLoadError({
      errorText: hasErrorText ? result.errorText : "",
      httpStatus: http?.status,
      statusText: http?.status_text,
      url: normalizedUrl,
    });
  }
  return {
    target_id: targetId,
    document_id: result.loaderId,
    url: normalizedUrl,
    ...(loadError ? { load_error: loadError } : {}),
  };
}

async function committedErrorPage(connection, sessionId, loaderId) {
  const { frameTree } = await connection.send("Page.getFrameTree", {}, sessionId);
  return typeof loaderId === "string" && loaderId.length > 0 && frameTree?.frame?.loaderId === loaderId && frameTree.frame.unreachableUrl !== undefined;
}

function sleepWithSignal(milliseconds, signal) {
  assertNotCancelled(signal);
  return new Promise((resolve, reject) => {
    const onAbort = () => {
      clearTimeout(timer);
      try { assertNotCancelled(signal); } catch (error) { reject(error); }
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, milliseconds);
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

export async function waitForBrowserState({
  connection,
  sessionId,
  targetId,
  documentId,
  kind,
  selector,
  timeoutMs,
  signal,
  now = Date.now,
  sleep = sleepWithSignal,
}) {
  assertNotCancelled(signal);
  const wait = normalizeWait(kind, selector, timeoutMs);
  const startedAt = now();
  while (true) {
    assertNotCancelled(signal);
    await assertCurrentDocument(connection, sessionId, targetId, documentId);
    assertNotCancelled(signal);
    const response = await connection.send(
      "Runtime.evaluate",
      {
        expression: wait.expression,
        returnByValue: true,
        awaitPromise: false,
      },
      sessionId,
    );
    assertNotCancelled(signal);
    if (response?.exceptionDetails) {
      throw new BrowserCompatibilityError(
        "browser_wait_invalid",
        `browser ${wait.kind} wait evaluation failed`,
      );
    }
    if (response?.result?.value === true) {
      return {
        target_id: targetId,
        document_id: documentId,
        kind: wait.kind,
        ok: true,
        elapsed_ms: Math.max(0, now() - startedAt),
      };
    }
    const remaining = wait.timeoutMs - (now() - startedAt);
    if (remaining <= 0) {
      throw new BrowserCompatibilityError(
        "browser_wait_timeout",
        `browser ${wait.kind} wait timed out after ${wait.timeoutMs}ms`,
      );
    }
    await sleep(Math.min(WAIT_POLL_INTERVAL_MS, remaining), signal);
  }
}

function normalizeNavigationUrl(rawUrl) {
  if (typeof rawUrl !== "string" || !rawUrl || utf8ByteLength(rawUrl) > MAX_URL_BYTES) {
    throw new BrowserCompatibilityError(
      "browser_navigation_invalid",
      `browser navigation URL must be a non-empty string no larger than ${MAX_URL_BYTES} UTF-8 bytes`,
    );
  }
  let url;
  try {
    url = new URL(rawUrl);
  } catch {
    throw new BrowserCompatibilityError(
      "browser_navigation_invalid",
      "browser navigation URL must be absolute",
    );
  }
  if (url.href !== "about:blank" && url.protocol !== "http:" && url.protocol !== "https:") {
    throw new BrowserCompatibilityError(
      "browser_navigation_invalid",
      "browser navigation URL must use HTTP, HTTPS, or about:blank",
    );
  }
  if (url.username || url.password) {
    throw new BrowserCompatibilityError(
      "browser_navigation_invalid",
      "browser navigation URL credentials are forbidden",
    );
  }
  return url.toString();
}

function normalizeWait(kind, selector, timeoutMs) {
  const normalizedTimeout = timeoutMs ?? DEFAULT_WAIT_TIMEOUT_MS;
  if (
    !Number.isSafeInteger(normalizedTimeout) ||
    normalizedTimeout < MIN_WAIT_TIMEOUT_MS ||
    normalizedTimeout > MAX_WAIT_TIMEOUT_MS
  ) {
    throw new BrowserCompatibilityError(
      "browser_wait_invalid",
      `browser wait timeout must be between ${MIN_WAIT_TIMEOUT_MS} and ${MAX_WAIT_TIMEOUT_MS} milliseconds`,
    );
  }
  if (kind === "idle") {
    return {
      kind,
      timeoutMs: normalizedTimeout,
      expression: "document.readyState === 'complete'",
    };
  }
  if (
    kind !== "selector" ||
    typeof selector !== "string" ||
    !selector ||
    utf8ByteLength(selector) > MAX_SELECTOR_BYTES
  ) {
    throw new BrowserCompatibilityError(
      "browser_wait_invalid",
      `browser selector wait requires a selector no larger than ${MAX_SELECTOR_BYTES} UTF-8 bytes`,
    );
  }
  const serializedSelector = JSON.stringify(selector);
  return {
    kind,
    timeoutMs: normalizedTimeout,
    expression: `(() => {
      const element = document.querySelector(${serializedSelector});
      if (!element) return false;
      const style = getComputedStyle(element);
      const rect = element.getBoundingClientRect();
      return style.visibility !== "hidden" && style.display !== "none" && rect.width > 0 && rect.height > 0;
    })()`,
  };
}

async function assertCurrentDocument(connection, sessionId, targetId, documentId) {
  const frameTree = await connection.send("Page.getFrameTree", {}, sessionId);
  if (typeof documentId !== "string" || !documentId || frameTree?.frameTree?.frame?.loaderId !== documentId) {
    throw new BrowserCompatibilityError(
      "stale_document_reference",
      `browser target ${JSON.stringify(targetId)} moved away from the requested document`,
    );
  }
}

function utf8ByteLength(value) {
  return new TextEncoder().encode(value).byteLength;
}
