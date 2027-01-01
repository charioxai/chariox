// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { readFile } from "node:fs/promises"
import { fileURLToPath } from "node:url"
import type {
  PublicationTraceLevel,
  WorkflowInvocationResult,
  WorkflowPublicationConfig,
} from "./publication-types.js"
import {
  collectPublicationTraceEvents,
  createPublicationTraceStreamState,
} from "./publication-trace-events.js"
import {
  isTerminalWorkflowRunStatus,
  WORKFLOW_RUN_STATUS_CLASSES,
} from "./workflow-run-status.js"

type ViewerApp = {
  get: (path: string, handler: (request: unknown, reply: ViewerReply) => unknown) => unknown
}

type ViewerReply = {
  code: (code: number) => ViewerReply
  type: (contentType: string) => ViewerReply
  header?: (name: string, value: string) => ViewerReply
}

type ViewerTraceNode = {
  nodeId: string
  nodeLabel: string
  agentAlias: string
  levels: PublicationTraceLevel[]
}

export const PUBLICATION_VIEWER_FORM_INVOKE_PATH = "/.well-known/chariox/publication/human-http/invoke"
export const PUBLICATION_VIEWER_INVOCATION_PATH = "/.well-known/chariox/publication/viewer/invocations"
export const PUBLICATION_VIEWER_FONTS_PATH = "/.well-known/chariox/publication/viewer/fonts"

const VIEWER_FONT_FILES: Readonly<Record<string, { readonly mime: string; readonly weight: number; readonly unicodeRange: string }>> = {
  "instrument-sans-latin-ext.a7bedd76b981e6cc.woff2": {
    mime: "font/woff2",
    weight: 400,
    unicodeRange: "U+0100-02BA, U+02BD-02C5, U+02C7-02CC, U+02CE-02D7, U+02DD-02FF, U+0304, U+0308, U+0329, U+1D00-1DBF, U+1E00-1E9F, U+1EF2-1EFF, U+2020, U+20A0-20AB, U+20AD-20C4, U+2113, U+2C60-2C7F, U+A720-A7FF",
  },
  "instrument-sans-latin.9a91efaa3599a6ef.woff2": {
    mime: "font/woff2",
    weight: 400,
    unicodeRange: "U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+0304, U+0308, U+0329, U+2000-206F, U+20AC, U+2122, U+2191, U+2193, U+2212, U+2215, U+FEFF, U+FFFD",
  },
}

export const PUBLICATION_VIEWER_FONT_FILES: readonly string[] = Object.keys(VIEWER_FONT_FILES)
export const PUBLICATION_VIEWER_EMBEDDED_FONTS_GLOBAL = "__charioxEmbeddedPublicationViewerFontsBase64"

const viewerFontCache = new Map<string, Promise<Buffer | null>>()

async function readViewerFont(file: string): Promise<Buffer | null> {
  const packagedPath = fileURLToPath(new URL(`./agent-trigger-assets/${file}`, import.meta.url))
  const fromPackage = await readFile(packagedPath).catch(() => null)
  if (fromPackage) return fromPackage
  const embedded = (globalThis as Record<string, unknown>)[PUBLICATION_VIEWER_EMBEDDED_FONTS_GLOBAL]
  if (embedded && typeof embedded === "object" && Object.prototype.hasOwnProperty.call(embedded, file)) {
    const encoded = (embedded as Record<string, unknown>)[file]
    if (typeof encoded === "string" && encoded.length > 0) return Buffer.from(encoded, "base64")
  }
  const sourcePath = fileURLToPath(new URL(`../../../packages/ui-shell/src/assets/fonts/${file}`, import.meta.url))
  return readFile(sourcePath).catch(() => null)
}

function loadViewerFont(file: string): Promise<Buffer | null> {
  if (!Object.prototype.hasOwnProperty.call(VIEWER_FONT_FILES, file)) return Promise.resolve(null)
  const cached = viewerFontCache.get(file)
  if (cached) return cached
  const pending = readViewerFont(file)
  viewerFontCache.set(file, pending)
  return pending
}

const VIEWER_FONT_FACES = Object.entries(VIEWER_FONT_FILES)
  .map(([file, spec]) => `    @font-face { font-family: "Instrument Sans"; src: url("${PUBLICATION_VIEWER_FONTS_PATH}/${file}") format("woff2"); font-style: normal; font-weight: ${spec.weight}; font-display: swap; unicode-range: ${spec.unicodeRange}; }`)
  .join("\n")

export function installPublicationViewerFontRoutes(app: ViewerApp) {
  app.get(`${PUBLICATION_VIEWER_FONTS_PATH}/:file`, async (request, reply) => {
    const params = (request as { params?: Record<string, unknown> } | null)?.params
    const file = typeof params?.file === "string" ? params.file : ""
    const spec = Object.prototype.hasOwnProperty.call(VIEWER_FONT_FILES, file) ? VIEWER_FONT_FILES[file] : undefined
    if (!spec) {
      reply.code(404)
      return { error: "not found" }
    }
    const bytes = await loadViewerFont(file)
    if (!bytes) {
      reply.code(404)
      return { error: "not found" }
    }
    reply.header?.("cache-control", "public, max-age=31536000, immutable")
    reply.type(spec.mime)
    return bytes
  })
}

export function installPublicationViewerRoutes(app: ViewerApp, publication: WorkflowPublicationConfig) {
  app.get("/", async (_request, reply) => {
    if (!viewerTransport(publication)) {
      reply.code(404)
      return { error: "not found" }
    }
    reply.type("text/html; charset=utf-8")
    return publicationViewerPage(publication)
  })
  installPublicationViewerFontRoutes(app)
}

export function publicationViewerResultPage(
  publication: WorkflowPublicationConfig,
  result: WorkflowInvocationResult,
  invocationRequestId?: string,
  preserveRequestUrl = false,
  invocationInput?: unknown,
) {
  const workflowRunId = result.workflow_run?.id ?? null
  const terminal = isTerminalWorkflowRunStatus(result.workflow_run?.status ?? "")
  const eventsUrl = invocationRequestId && (result.queued || (workflowRunId && !terminal))
    ? `/.well-known/chariox/publication/invocations/${encodeURIComponent(invocationRequestId)}/events`
    : workflowRunId && !terminal
      ? `/.well-known/chariox/publication/runs/${encodeURIComponent(workflowRunId)}/events`
      : null
  return publicationViewerPage(publication, {
    result,
    eventsUrl,
    invocationRequestId: invocationRequestId ?? null,
    preserveRequestUrl,
    invocationInput,
  })
}

export function publicationViewerPage(
  publication: WorkflowPublicationConfig,
  options: {
    result?: WorkflowInvocationResult
    eventsUrl?: string | null
    invocationRequestId?: string | null
    preserveRequestUrl?: boolean
    invocationInput?: unknown
  } = {},
) {
  const transport = viewerTransport(publication) ?? "human_http"
  const traceNodes = viewerTraceNodes(publication)
  const pageTitle = publicationTitle(publication)
  const config = {
    publicationId: publication.publication_id,
    transport,
    title: pageTitle,
    showComposer: viewerComposerEnabled(publication),
    initialResult: options.result ?? null,
    invocationRequestId: options.invocationRequestId ?? null,
    permalink: options.invocationRequestId && !options.preserveRequestUrl
      ? `${PUBLICATION_VIEWER_INVOCATION_PATH}/${encodeURIComponent(options.invocationRequestId)}`
      : null,
    initialTraces: options.result?.workflow_run
      ? collectPublicationTraceEvents(publication, options.result.workflow_run, createPublicationTraceStreamState())
      : [],
    optimisticPrompt: publicationInputPrompt(options.invocationInput),
    traceNodes,
    eventsUrl: options.eventsUrl ?? null,
    humanFormInvokePath: PUBLICATION_VIEWER_FORM_INVOKE_PATH,
    humanPromptTarget: promptTargetParts(publication.route ?? "/"),
    directRouteRoots: publicationDirectRouteRoots(publication),
    statusClasses: WORKFLOW_RUN_STATUS_CLASSES,
  }
  const hasTraces = traceNodes.length > 0
  const showComposer = viewerComposerEnabled(publication)
  return htmlDocument(
    pageTitle,
    [
      `<main class="publication-viewer${hasTraces ? " has-traces" : ""}${showComposer ? " has-composer" : ""}">`,
      "  <section class=\"output-pane\">",
      "    <header class=\"viewer-bar\">",
      `      <h1>${escapeHtml(pageTitle)}</h1>`,
      "      <div id=\"run-state\" class=\"run-state\" hidden><span id=\"run-dot\" aria-hidden=\"true\"></span><span id=\"status\"></span></div>",
      "      <p id=\"queue-status\" hidden></p>",
      "    </header>",
      "    <section id=\"output-surface\" class=\"output-surface\" aria-live=\"polite\">",
      "      <div id=\"empty-output\" class=\"empty-state\"><span>Output</span><p>The latest update will appear here.</p></div>",
      "      <div id=\"error-output\" class=\"error-state\" role=\"alert\" hidden></div>",
      "      <pre id=\"output\" hidden></pre>",
      "      <div id=\"html-output\" class=\"html-output\" hidden></div>",
      "    </section>",
      "  </section>",
      hasTraces ? "  <div id=\"rail-resizer\" class=\"rail-resizer\" role=\"separator\" aria-label=\"Resize activity\" aria-orientation=\"vertical\" tabindex=\"0\"></div>" : "",
      hasTraces ? traceRailMarkup(traceNodes) : "",
      showComposer ? composerMarkup(hasTraces) : "",
      "</main>",
      "<script>",
      `window.__charioxPublicationViewerConfig = ${safeJson(config)};`,
      viewerScript(),
      "</script>",
    ].filter(Boolean).join("\n"),
  )
}

function publicationTitle(publication: WorkflowPublicationConfig): string {
  const named = publication.workflow_name?.trim()
  if (named) return named
  const ref = publication.workflow_ref?.trim()
  if (ref && !/^(?:wf[-_]|workflow[-_]|[0-9a-f]{8,}$|[0-9a-f]{8}-[0-9a-f]{4}-)/i.test(ref)) return ref
  return "Workflow"
}

export function viewerTraceNodes(publication: WorkflowPublicationConfig): ViewerTraceNode[] {
  const exposure = publication.trace_exposure?.nodes ?? {}
  return Object.entries(exposure)
    .filter(([, levels]) => levels.length > 0)
    .map(([nodeId, levels]) => {
      const context = publication.trace_context?.nodes[nodeId]
      return {
        nodeId,
        nodeLabel: context?.node_label?.trim() || nodeId,
        agentAlias: context?.agent_alias?.trim() || context?.agent_id?.trim() || nodeId,
        levels,
      }
    })
}

export function viewerComposerEnabled(publication: WorkflowPublicationConfig): boolean {
  const transport = viewerTransport(publication)
  if (transport !== "human_http") return false
  return (publication.methods ?? ["GET", "POST"]).includes("POST")
}

function publicationInputPrompt(input: unknown): string | null {
  if (typeof input === "string") return input.trim() || null
  if (!input || typeof input !== "object" || Array.isArray(input)) return null
  const prompt = (input as Record<string, unknown>).prompt
  return typeof prompt === "string" ? prompt.trim() || null : null
}

function viewerTransport(publication: WorkflowPublicationConfig) {
  const transport = publication.transport ?? "human_http"
  return transport === "human_http" ? transport : null
}

function traceRailMarkup(nodes: ViewerTraceNode[]) {
  return [
    "  <aside id=\"trace-rail\" class=\"trace-rail\">",
    "    <header class=\"trace-bar\"><h2>Activity</h2></header>",
    "    <nav id=\"trace-selector\" class=\"trace-selector\" aria-label=\"Activity\">",
    ...nodes.map((node, index) => `      <button type="button" data-trace-select="${escapeHtml(node.nodeId)}" aria-pressed="${index === 0 ? "true" : "false"}">${escapeHtml(node.nodeLabel)}</button>`),
    "    </nav>",
    "    <div id=\"trace-grid\" class=\"trace-grid\">",
    ...nodes.map((node, index) => [
      `      <section class="trace-agent-pane${index === 0 ? " is-selected" : ""}" data-trace-node="${escapeHtml(node.nodeId)}">`,
      `        <header><strong>${escapeHtml(node.nodeLabel)}</strong></header>`,
      "        <div class=\"trace-feed\"><div class=\"trace-empty\">No activity yet.</div></div>",
      "      </section>",
    ].join("\n")),
    "    </div>",
    "  </aside>",
  ].join("\n")
}

function composerMarkup(hasTraces: boolean) {
  return [
    `  <form id="invoke-form" class="invoke-form ${hasTraces ? "composer-under-traces" : "composer-under-output"}">`,
    "    <p id=\"composer-error\" class=\"composer-error\" role=\"alert\" hidden></p>",
    "    <div class=\"invoke-box\">",
    "      <div id=\"attached-files\" class=\"attached-files\" hidden></div>",
    "      <div class=\"invoke-row\">",
    "        <label class=\"attach-button\" title=\"Attach files\"><input type=\"file\" name=\"artifact\" multiple><span class=\"invoke-icon\" aria-hidden=\"true\">+</span><span class=\"sr-only\">Attach files</span></label>",
    "        <label for=\"prompt\" class=\"sr-only\">Prompt</label>",
    "        <textarea id=\"prompt\" name=\"prompt\" rows=\"1\" placeholder=\"Send a prompt…\"></textarea>",
    "        <button type=\"submit\" aria-label=\"Send prompt\"><span class=\"invoke-icon\" aria-hidden=\"true\">↑</span></button>",
    "      </div>",
    "    </div>",
    "  </form>",
  ].join("\n")
}

function viewerScript() {
  return String.raw`
(() => {
const viewerConfig = window.__charioxPublicationViewerConfig || {};
const rootEl = document.querySelector('.publication-viewer');
const formEl = document.querySelector('#invoke-form');
const promptEl = document.querySelector('#prompt');
const fileInputEl = formEl?.querySelector('input[type="file"]');
const attachedFilesEl = document.querySelector('#attached-files');
const composerErrorEl = document.querySelector('#composer-error');
const runStateEl = document.querySelector('#run-state');
const statusEl = document.querySelector('#status');
const runDotEl = document.querySelector('#run-dot');
const queueStatusEl = document.querySelector('#queue-status');
const outputEl = document.querySelector('#output');
const emptyOutputEl = document.querySelector('#empty-output');
const errorOutputEl = document.querySelector('#error-output');
const htmlOutputEl = document.querySelector('#html-output');
const traceRailEl = document.querySelector('#trace-rail');
const traceKeys = new Set();
const outputOnlyEmbed = new URLSearchParams(window.location.search).get('chariox_embed') === 'output';

if (outputOnlyEmbed) rootEl?.classList.add('is-output-only');
if (!viewerConfig.showComposer && formEl) formEl.hidden = true;
if (viewerConfig.permalink) {
  const permalink = publicationUrl(viewerConfig.permalink);
  if (window.location.pathname !== permalink) window.history.replaceState(null, '', permalink);
}
setupTraceRail();
setupRailResize();
let latestWorkflowRun = viewerConfig.initialResult?.workflow_run || null;
let latestRunHydrationTimer = null;
renderRun(latestWorkflowRun);
if (latestWorkflowRun && isTerminalStatus(latestWorkflowRun.status)) {
  setTimeout(() => postSettledRun(latestWorkflowRun.status, latestWorkflowRun), 250);
}
renderOptimisticPrompt(viewerConfig.optimisticPrompt);
for (const trace of viewerConfig.initialTraces || []) renderTrace(trace);
if (!latestWorkflowRun) void hydrateLatestRun();
if (viewerConfig.eventsUrl) subscribeHumanHttpEvents(viewerConfig.eventsUrl);
if (viewerConfig.initialResult?.queued) renderQueueStatus(viewerConfig.initialResult.response || viewerConfig.initialResult);

function syncPromptHeight() {
  if (!promptEl) return;
  promptEl.style.height = 'auto';
  const maxPx = parseFloat(getComputedStyle(promptEl).maxHeight) || 144;
  promptEl.style.height = Math.min(promptEl.scrollHeight, maxPx) + 'px';
}

function renderAttachedFiles() {
  if (!attachedFilesEl || !fileInputEl) return;
  const files = Array.from(fileInputEl.files || []);
  attachedFilesEl.replaceChildren();
  attachedFilesEl.hidden = files.length === 0;
  for (const file of files) {
    const chip = document.createElement('span');
    chip.className = 'attached-file-chip';
    chip.textContent = file.name;
    attachedFilesEl.append(chip);
  }
}

promptEl?.addEventListener('input', () => {
  clearComposerError();
  syncPromptHeight();
});
promptEl?.addEventListener('keydown', (event) => {
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    formEl?.requestSubmit();
  }
});
fileInputEl?.addEventListener('change', () => {
  clearComposerError();
  renderAttachedFiles();
});
syncPromptHeight();

formEl?.addEventListener('submit', async (event) => {
  event.preventDefault();
  const form = event.currentTarget;
  const data = new FormData(form);
  const prompt = String(data.get('prompt') ?? '').trim();
  const files = data.getAll('artifact').filter((item) => item instanceof File && item.size > 0);
  if (!prompt && files.length === 0) return;
  const artifacts = await Promise.all(files.map(readArtifact));
  await invokePublication(prompt, artifacts);
});

window.addEventListener('message', (event) => {
  if (event.source !== window.parent) return;
  if (event.data?.type === 'chariox:publication:snapshot') {
    if (latestWorkflowRun && isTerminalStatus(latestWorkflowRun.status)) {
      postSettledRun(latestWorkflowRun.status, latestWorkflowRun);
    }
    return;
  }
  if (event.data?.type !== 'chariox:publication:invoke') return;
  const prompt = String(event.data.prompt ?? '').trim();
  const artifacts = Array.isArray(event.data.artifacts) ? event.data.artifacts : [];
  if (!prompt && artifacts.length === 0) return;
  void invokePublication(prompt, artifacts);
});

async function invokePublication(prompt, artifacts) {
  const button = formEl?.querySelector('button[type="submit"]');
  if (button) button.disabled = true;
  clearComposerError();
  setStatus('Running');
  try {
    const outcome = await invokeHumanHttp(prompt, artifacts);
    if (outcome.ok) return;
    if (outcome.composerError) {
      restoreRunState();
      showComposerError(outcome.composerError);
      return;
    }
    setStatus('Failed', true);
  } catch {
    restoreRunState();
    showComposerError(SEND_ERROR_NO_CONNECTION);
  } finally {
    if (button) button.disabled = false;
  }
}

async function hydrateLatestRun() {
  if (latestRunHydrationTimer) {
    clearTimeout(latestRunHydrationTimer);
    latestRunHydrationTimer = null;
  }
  try {
    const response = await fetch(publicationUrl('/.well-known/chariox/publication/status'), {
      headers: { accept: 'application/json' },
    });
    if (!response.ok) return;
    const status = await response.json();
    if (status.latest_run) renderRun(status.latest_run);
    for (const trace of status.latest_traces || []) renderTrace(trace);
    if (status.latest_run && !isTerminalStatus(status.latest_run.status)) {
      latestRunHydrationTimer = setTimeout(() => void hydrateLatestRun(), 1_000);
    }
  } catch {
    if (latestWorkflowRun && !isTerminalStatus(latestWorkflowRun.status)) {
      latestRunHydrationTimer = setTimeout(() => void hydrateLatestRun(), 1_000);
    }
  }
}

async function invokeHumanHttp(prompt, artifacts) {
  let response;
  try {
    response = await fetch(publicationUrl(viewerConfig.humanFormInvokePath), {
      method: 'POST',
      headers: { accept: 'text/html', 'content-type': 'application/json' },
      body: JSON.stringify({ prompt, artifacts }),
    });
  } catch {
    return { ok: false, composerError: SEND_ERROR_NO_CONNECTION };
  }
  if (response.status === 413) {
    return { ok: false, composerError: SEND_ERROR_FILE_TOO_LARGE };
  }
  if (response.status === 429) {
    return { ok: false, composerError: SEND_ERROR_RATE_LIMITED };
  }
  const contentType = response.headers.get('content-type') || '';
  if (!response.ok && !contentType.includes('text/html')) {
    return { ok: false, composerError: null };
  }
  let html;
  try {
    html = await response.text();
  } catch {
    return { ok: false, composerError: SEND_ERROR_NO_CONNECTION };
  }
  formEl?.reset();
  syncPromptHeight();
  renderAttachedFiles();
  const rootUrl = new URL(publicationUrl('/'), window.location.href);
  if (outputOnlyEmbed) rootUrl.searchParams.set('chariox_embed', 'output');
  window.history.replaceState(null, '', rootUrl.pathname + rootUrl.search);
  document.open();
  document.write(html);
  document.close();
  return { ok: true, composerError: null };
}

function renderOptimisticPrompt(prompt) {
  if (!prompt) return;
  for (const node of viewerConfig.traceNodes || []) {
    renderTrace({
      workflow_run_id: 'pending',
      workflow_node_run_id: 'pending:' + node.nodeId,
      node_id: node.nodeId,
      level: 'user_prompt',
      sequence: 0,
      timestamp_ms: Date.now(),
      message: prompt,
      data: { source: 'publication_input' },
    });
  }
}

function subscribeHumanHttpEvents(path) {
  let eventStreamSettled = false;
  let reconnectScheduled = false;
  const events = new EventSource(publicationUrl(path));
  const reconnect = () => {
    if (eventStreamSettled || reconnectScheduled) return;
    reconnectScheduled = true;
    events.close();
    setTimeout(() => subscribeHumanHttpEvents(path), 1_000);
  };
  events.addEventListener('queued', (event) => applyPublicationEvent('queued', parseEventData(event)));
  events.addEventListener('status', (event) => applyPublicationEvent('status', parseEventData(event)));
  events.addEventListener('started', (event) => applyPublicationEvent('started', parseEventData(event)));
  events.addEventListener('partial', (event) => applyPublicationEvent('partial', parseEventData(event)));
  events.addEventListener('trace', (event) => applyPublicationEvent('trace', parseEventData(event)));
  events.addEventListener('final', (event) => { eventStreamSettled = true; applyPublicationEvent('final', parseEventData(event)); events.close(); });
  events.addEventListener('timeout', (event) => { applyPublicationEvent('timeout', parseEventData(event)); reconnect(); });
  events.addEventListener('error', () => {
    reconnect();
  });
}

async function consumeSseStream(body) {
  const reader = body.pipeThrough(new TextDecoderStream()).getReader();
  let buffer = '';
  while (true) {
    const { value, done } = await reader.read();
    if (done) break;
    buffer += value;
    let index;
    while ((index = buffer.indexOf('\n\n')) >= 0) {
      const frame = buffer.slice(0, index);
      buffer = buffer.slice(index + 2);
      const parsed = parseSseFrame(frame);
      if (parsed) applyPublicationEvent(parsed.event, parsed.data);
    }
  }
}

function parseSseFrame(frame) {
  let event = 'message';
  const data = [];
  for (const line of frame.split(/\r?\n/)) {
    if (line.startsWith('event:')) event = line.slice(6).trim();
    if (line.startsWith('data:')) data.push(line.slice(5).trimStart());
  }
  if (!data.length) return null;
  return { event, data: JSON.parse(data.join('\n')) };
}

function parseEventData(event) {
  return JSON.parse(event.data || '{}');
}

function applyPublicationEvent(type, payload) {
  if (type === 'queued') renderQueueStatus(payload);
  if (type === 'started' || type === 'status') {
    renderRun(payload.workflow_run);
    if (type === 'started' && !isTerminalStatus(payload.workflow_run?.status)) {
      setStatus('Running', false, payload.workflow_run);
    }
  }
  if (type === 'partial') renderOutput(payload.message ?? '', 'progress');
  if (type === 'trace') renderTrace(payload);
  if (type === 'final') {
    const finalStatus = payload.workflow_run?.status || 'Completed';
    const failed = isFailureStatus(finalStatus);
    if (!failed) {
      const finalMessage = outputMessage(payload.workflow_run?.final_output);
      if (finalMessage !== null) renderOutput(finalMessage, 'final');
      else if (payload.message !== undefined) renderOutput(payload.message, 'final');
      else renderRun(payload.workflow_run);
    }
    setStatus(finalStatus, failed, payload.workflow_run);
  }
  if (type === 'timeout') setStatus('Running');
}

function renderRun(run) {
  if (!run) return false;
  latestWorkflowRun = run;
  const failed = isFailureStatus(run.status);
  setStatus(run.status || 'Running', failed, run);
  if (queueStatusEl) { queueStatusEl.hidden = true; queueStatusEl.textContent = ''; }
  if (failed) return true;
  const finalMessage = outputMessage(run.final_output);
  if (finalMessage !== null) {
    renderOutput(finalMessage, 'final');
    return true;
  }
  const intermediate = Array.isArray(run.intermediate_outputs) ? run.intermediate_outputs.at(-1) : null;
  const intermediateMessage = outputMessage(intermediate?.output);
  if (intermediateMessage !== null) {
    renderOutput(intermediateMessage, 'progress');
    return true;
  }
  return false;
}

function outputMessage(output) {
  if (typeof output === 'string') return output;
  if (!output || typeof output !== 'object') return null;
  if (typeof output.message === 'string') return output.message;
  if (output.output && typeof output.output === 'object') return outputMessage(output.output);
  try { return JSON.stringify(output); } catch { return String(output); }
}

function renderQueueStatus(payload) {
  setStatus('Waiting');
  if (!queueStatusEl) return;
  const position = payload?.queue_position ?? payload?.position ?? payload?.queued_prompt?.position ?? payload?.response?.queued_prompt?.position;
  const details = [];
  if (typeof position === 'number') details.push('position ' + position);
  if (payload?.queue_ref) details.push(payload.queue_ref);
  queueStatusEl.hidden = details.length === 0;
  queueStatusEl.textContent = details.length ? 'Queued · ' + details.join(' · ') : '';
}

const PUBLIC_ERROR_MESSAGE = 'This Workflow cannot run right now.';
const SEND_ERROR_FILE_TOO_LARGE = 'That file is too large to send.';
const SEND_ERROR_RATE_LIMITED = 'Please try again in a moment.';
const SEND_ERROR_NO_CONNECTION = 'Could not send because there is no connection.';

function statusClass(status) {
  const key = String(status || '').trim().toLowerCase();
  const classes = viewerConfig.statusClasses;
  return classes && Object.prototype.hasOwnProperty.call(classes, key) ? classes[key] : null;
}

function isFailureStatus(status) {
  return statusClass(status) === 'error';
}

function clearComposerError() {
  if (!composerErrorEl) return;
  composerErrorEl.hidden = true;
  composerErrorEl.textContent = '';
}

function showComposerError(message) {
  if (!composerErrorEl) {
    showErrorOutput(message);
    return;
  }
  composerErrorEl.textContent = message;
  composerErrorEl.hidden = false;
}

function restoreRunState() {
  setStatus(latestWorkflowRun && !isTerminalStatus(latestWorkflowRun.status) ? latestWorkflowRun.status : '');
}

function showErrorOutput(message) {
  if (htmlOutputEl) { htmlOutputEl.hidden = true; htmlOutputEl.replaceChildren(); }
  if (outputEl) { outputEl.hidden = true; outputEl.textContent = ''; }
  if (emptyOutputEl) emptyOutputEl.hidden = true;
  if (errorOutputEl) {
    errorOutputEl.textContent = message;
    errorOutputEl.hidden = false;
  }
  document.querySelectorAll('.trace-feed .trace-empty').forEach((node) => node.remove());
}

function setStatus(status, warning = false, workflowRun = null) {
  const kind = statusClass(status);
  const terminal = kind === 'done' || kind === 'error';
  const failed = Boolean(warning) || kind === 'error';
  const active = !failed && kind === 'active';
  if (runStateEl && statusEl && runDotEl) {
    if (failed) {
      runStateEl.hidden = true;
      delete runStateEl.dataset.state;
      runStateEl.removeAttribute('role');
      runDotEl.hidden = true;
      runDotEl.removeAttribute('aria-label');
      statusEl.textContent = '';
      showErrorOutput(PUBLIC_ERROR_MESSAGE);
    } else if (active) {
      runStateEl.hidden = false;
      runStateEl.dataset.state = 'active';
      runStateEl.setAttribute('role', 'status');
      runDotEl.hidden = false;
      runDotEl.dataset.state = 'active';
      runDotEl.setAttribute('aria-label', 'Working');
      statusEl.textContent = '';
    } else {
      runStateEl.hidden = true;
      delete runStateEl.dataset.state;
      runStateEl.removeAttribute('role');
      runDotEl.hidden = true;
      runDotEl.removeAttribute('aria-label');
      statusEl.textContent = '';
    }
  }
  if (terminal) postSettledRun(status, workflowRun);
}

function isTerminalStatus(status) {
  const kind = statusClass(status);
  return kind === 'done' || kind === 'error';
}

function postSettledRun(status, workflowRun) {
  if (window.parent === window) return;
  window.parent.postMessage({
    type: 'chariox:publication:settled',
    publicationId: viewerConfig.publicationId,
    status: String(status || ''),
    workflowRun,
  }, '*');
}

function renderOutput(message, phase) {
  const normalizedMessage = normalizeViewerMessage(message);
  emptyOutputEl.hidden = true;
  if (errorOutputEl) { errorOutputEl.hidden = true; errorOutputEl.textContent = ''; }
  htmlOutputEl.hidden = true;
  htmlOutputEl.replaceChildren();
  outputEl.hidden = true;
  outputEl.textContent = '';
  const renderable = renderableOutput(normalizedMessage);
  if (renderable) {
    htmlOutputEl.hidden = false;
    const frame = document.createElement('iframe');
    frame.title = phase === 'final' ? 'Workflow result' : 'Workflow progress';
    frame.setAttribute('sandbox', 'allow-scripts allow-forms allow-popups allow-modals allow-downloads');
    frame.setAttribute('referrerpolicy', 'no-referrer');
    if (renderable.html !== null) frame.srcdoc = renderable.html;
    if (renderable.src !== null) frame.src = publicationAppAssetUrl(renderable.src);
    htmlOutputEl.append(frame);
    return;
  }
  outputEl.hidden = false;
  outputEl.textContent = typeof normalizedMessage === 'string' ? normalizedMessage : JSON.stringify(normalizedMessage, null, 2);
}

function normalizeViewerMessage(message) {
  if (typeof message !== 'string') return outputMessage(message) ?? message;
  try {
    const parsed = JSON.parse(message);
    if (parsed && (parsed.kind === 'html' || parsed.kind === 'response')) return message;
    if (parsed && parsed.output && typeof parsed.output === 'object') {
      const nested = outputMessage(parsed.output);
      return nested === null ? message : normalizeViewerMessage(nested);
    }
    if (parsed && typeof parsed.message === 'string') return normalizeViewerMessage(parsed.message);
  } catch {
    // Plain-text messages are not JSON envelopes; render the raw string as-is.
    return message;
  }
  return message;
}

function renderableOutput(message) {
  if (typeof message !== 'string') return null;
  try {
    const parsed = JSON.parse(message);
    if (parsed && parsed.kind === 'html' && typeof parsed.html === 'string') return { html: parsed.html, src: null };
    if (parsed && parsed.kind === 'response' && parsed.response) {
      const mode = parsed.response.mode;
      if (mode === 'html') {
        const html = typeof parsed.response.html === 'string'
          ? parsed.response.html
          : typeof parsed.response.body === 'string'
            ? parsed.response.body
            : typeof parsed.html === 'string' ? parsed.html : null;
        if (html !== null) return { html, src: null };
      }
      if (mode === 'serve' && typeof parsed.response.entry === 'string') return { html: null, src: parsed.response.entry };
    }
  } catch {
    // Non-JSON output falls back to plain-text rendering.
    return null;
  }
  return null;
}

function setupTraceRail() {
  document.querySelectorAll('[data-trace-select]').forEach((button) => {
    button.addEventListener('click', () => selectTraceNode(button.dataset.traceSelect));
  });
  const observer = traceRailEl && typeof ResizeObserver === 'function'
    ? new ResizeObserver(([entry]) => {
        traceRailEl.classList.toggle('is-narrow', entry.contentRect.width < 560);
      })
    : null;
  if (traceRailEl) observer?.observe(traceRailEl);
}

function selectTraceNode(nodeId) {
  document.querySelectorAll('[data-trace-select]').forEach((button) => {
    button.setAttribute('aria-pressed', String(button.dataset.traceSelect === nodeId));
  });
  document.querySelectorAll('[data-trace-node]').forEach((pane) => {
    pane.classList.toggle('is-selected', pane.dataset.traceNode === nodeId);
  });
}

function setupRailResize() {
  const separator = document.querySelector('#rail-resizer');
  if (!separator || !rootEl) return;
  const setWidth = (width) => {
    const bounds = rootEl.getBoundingClientRect();
    const separatorWidth = separator.getBoundingClientRect().width;
    const next = Math.max(300, Math.min(bounds.width - separatorWidth - 360, width));
    rootEl.style.setProperty('--trace-width', next + 'px');
    separator.setAttribute('aria-valuenow', String(Math.round(next)));
  };
  separator.addEventListener('pointerdown', (event) => {
    event.preventDefault();
    const startX = event.clientX;
    const startWidth = traceRailEl?.getBoundingClientRect().width || 480;
    document.body.classList.add('is-resizing-rail');
    const move = (moveEvent) => setWidth(startWidth + startX - moveEvent.clientX);
    const done = () => {
      document.body.classList.remove('is-resizing-rail');
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', done);
      window.removeEventListener('pointercancel', done);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', done);
    window.addEventListener('pointercancel', done);
  });
  separator.addEventListener('keydown', (event) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    const current = traceRailEl?.getBoundingClientRect().width || 480;
    setWidth(current + (event.key === 'ArrowLeft' ? 32 : -32));
  });
}

function renderTrace(trace) {
  const nodeId = String(trace.node_id || '');
  const pane = document.querySelector('[data-trace-node="' + cssEscape(nodeId) + '"]');
  if (!pane) return;
  const feed = pane.querySelector('.trace-feed');
  const workflowRunId = String(trace.workflow_run_id || 'pending');
  const key = trace.level === 'user_prompt'
    ? ['user_prompt', nodeId, workflowRunId, trace.message].join(':')
    : [trace.workflow_run_id, trace.workflow_node_run_id, trace.level, trace.timestamp_ms, trace.message].join(':');
  if (trace.level === 'user_prompt' && workflowRunId !== 'pending') {
    const pendingKey = ['user_prompt', nodeId, 'pending', trace.message].join(':');
    const pendingItem = Array.from(feed.querySelectorAll('.trace-item'))
      .find((item) => item.dataset.traceKey === pendingKey);
    if (pendingItem) {
      traceKeys.delete(pendingKey);
      traceKeys.add(key);
      pendingItem.dataset.traceKey = key;
      pendingItem.dataset.traceRun = String(trace.workflow_node_run_id || workflowRunId);
      pendingItem.dataset.traceTimestamp = String(Number(trace.timestamp_ms) || 0);
      reorderTraceFeed(feed);
      return;
    }
  }
  if (traceKeys.has(key)) return;
  traceKeys.add(key);
  feed.querySelector('.trace-empty')?.remove();
  const item = document.createElement('article');
  item.className = 'trace-item trace-' + String(trace.level || 'event').replace(/[^a-z0-9_-]/gi, '-');
  item.dataset.traceKey = key;
  item.dataset.traceLevel = String(trace.level || 'event');
  item.dataset.traceRun = String(trace.workflow_node_run_id || workflowRunId);
  item.dataset.traceTimestamp = String(Number(trace.timestamp_ms) || 0);
  const label = traceLevelLabel(trace.level);
  const meta = document.createElement('div');
  meta.className = 'trace-meta';
  const title = document.createElement('strong');
  title.textContent = label;
  const timestamp = document.createElement('time');
  const time = Number(trace.timestamp_ms);
  timestamp.textContent = Number.isFinite(time) ? new Date(time).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }) : '';
  meta.append(title, timestamp);
  item.append(meta);
  renderTraceContent(item, trace);
  feed.append(item);
  reorderTraceFeed(feed);
  feed.scrollTop = feed.scrollHeight;
}

function reorderTraceFeed(feed) {
  const items = Array.from(feed.querySelectorAll('.trace-item'));
  const firstTimestampByRun = new Map();
  for (const item of items) {
    const run = item.dataset.traceRun || '';
    const timestamp = Number(item.dataset.traceTimestamp) || 0;
    firstTimestampByRun.set(run, Math.min(firstTimestampByRun.get(run) ?? timestamp, timestamp));
  }
  items.sort((left, right) => {
    const leftLevel = left.dataset.traceLevel || '';
    const rightLevel = right.dataset.traceLevel || '';
    const leftRun = left.dataset.traceRun || '';
    const rightRun = right.dataset.traceRun || '';
    if (leftRun !== rightRun) {
      return (firstTimestampByRun.get(leftRun) ?? 0) - (firstTimestampByRun.get(rightRun) ?? 0);
    }
    if (leftLevel === 'user_prompt' || rightLevel === 'user_prompt') {
      return leftLevel === rightLevel ? 0 : leftLevel === 'user_prompt' ? -1 : 1;
    }
    const leftSummary = leftLevel === 'output_summary';
    const rightSummary = rightLevel === 'output_summary';
    if (leftSummary !== rightSummary) return leftSummary ? 1 : -1;
    return Number(left.dataset.traceTimestamp || 0) - Number(right.dataset.traceTimestamp || 0);
  });
  for (const item of items) feed.append(item);
}

function renderTraceContent(item, trace) {
  const message = traceDisplayMessage(trace);
  if (trace.level === 'tool_use') {
    const code = document.createElement('pre');
    code.className = 'trace-code';
    code.textContent = message;
    item.append(code);
    return;
  }
  const prose = document.createElement('div');
  prose.className = 'trace-prose';
  renderTraceProse(prose, message);
  item.append(prose);
}

function traceDisplayMessage(trace) {
  const fallback = trace.message || JSON.stringify(trace.data ?? trace, null, 2);
  if (trace.level === 'tool_use' || typeof fallback !== 'string') return String(fallback ?? '');
  return naturalTraceMessage(fallback);
}

function naturalTraceMessage(message) {
  const trimmed = message.trim();
  if (!trimmed) return '';
  try {
    const parsed = JSON.parse(trimmed);
    const natural = naturalStructuredMessage(parsed);
    return natural || 'Produced a structured workflow update.';
  } catch {
    // Non-JSON trace messages are already plain text.
    return message;
  }
}

function naturalStructuredMessage(value) {
  if (typeof value === 'string') return naturalTraceMessage(value);
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  if (value.kind === 'html' && typeof value.html === 'string') return 'Generated an interactive HTML workflow update.';
  if (value.kind === 'response' && value.response?.mode === 'html') return 'Generated an interactive HTML workflow update.';
  for (const key of ['summary', 'text', 'content', 'message']) {
    if (typeof value[key] === 'string') return naturalTraceMessage(value[key]);
  }
  if (value.output && typeof value.output === 'object') return naturalStructuredMessage(value.output);
  return null;
}

function renderTraceProse(container, message) {
  const lines = String(message || '').replace(/\r\n/g, '\n').split('\n');
  let paragraph = [];
  let list = null;
  let code = null;
  const flushParagraph = () => {
    if (!paragraph.length) return;
    const element = document.createElement('p');
    appendInlineTraceFormatting(element, paragraph.join(' '));
    container.append(element);
    paragraph = [];
  };
  const flushList = () => { list = null; };
  for (const line of lines) {
    if (line.trim().startsWith(String.fromCharCode(96).repeat(3))) {
      flushParagraph(); flushList();
      if (code) { container.append(code); code = null; }
      else { code = document.createElement('pre'); code.className = 'trace-code'; }
      continue;
    }
    if (code) { code.textContent += (code.textContent ? '\n' : '') + line; continue; }
    const heading = line.match(/^(#{1,3})\s+(.+)$/);
    if (heading) {
      flushParagraph(); flushList();
      const element = document.createElement('h' + Math.min(heading[1].length + 2, 5));
      appendInlineTraceFormatting(element, heading[2]);
      container.append(element);
      continue;
    }
    const bullet = line.match(/^\s*[-*]\s+(.+)$/);
    if (bullet) {
      flushParagraph();
      if (!list || list.tagName !== 'UL') { list = document.createElement('ul'); container.append(list); }
      const item = document.createElement('li');
      appendInlineTraceFormatting(item, bullet[1]);
      list.append(item);
      continue;
    }
    const ordered = line.match(/^\s*\d+[.)]\s+(.+)$/);
    if (ordered) {
      flushParagraph();
      if (!list || list.tagName !== 'OL') { list = document.createElement('ol'); container.append(list); }
      const item = document.createElement('li');
      appendInlineTraceFormatting(item, ordered[1]);
      list.append(item);
      continue;
    }
    if (!line.trim()) { flushParagraph(); flushList(); continue; }
    flushList();
    paragraph.push(line.trim());
  }
  flushParagraph();
  if (code) container.append(code);
}

function appendInlineTraceFormatting(container, text) {
  const pattern = /(\x60[^\x60]+\x60|\*\*[^*]+\*\*|_[^_]+_)/g;
  let cursor = 0;
  for (const match of text.matchAll(pattern)) {
    if (match.index > cursor) container.append(document.createTextNode(text.slice(cursor, match.index)));
    const token = match[0];
    const element = document.createElement(token.charCodeAt(0) === 96 ? 'code' : token.startsWith('**') ? 'strong' : 'em');
    element.textContent = token.startsWith('**') ? token.slice(2, -2) : token.slice(1, -1);
    container.append(element);
    cursor = match.index + token.length;
  }
  if (cursor < text.length) container.append(document.createTextNode(text.slice(cursor)));
}

function traceLevelLabel(level) {
  return ({ user_prompt: 'Prompt', output_summary: 'Summary', assistant_messages: 'Assistant', thinking: 'Thinking', tool_use: 'Tool call' })[level] || 'Trace';
}

function cssEscape(value) {
  return window.CSS?.escape ? window.CSS.escape(value) : value.replace(/["\\]/g, '\\$&');
}

async function readArtifact(file) {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = '';
  const chunkSize = 0x8000;
  for (let index = 0; index < bytes.length; index += chunkSize) binary += String.fromCharCode(...bytes.slice(index, index + chunkSize));
  const base64 = btoa(binary);
  return { name: file.name, type: file.type || 'application/octet-stream', size_bytes: file.size, data_url: 'data:' + (file.type || 'application/octet-stream') + ';base64,' + base64, base64 };
}

function publicationUrl(path) {
  if (!path || !path.startsWith('/')) return path;
  const match = window.location.pathname.match(/^(\/display\/[^/]+)/);
  if (match) return match[1] + path;
  const prefix = publicationIngressPrefix();
  return prefix ? prefix + path : path;
}

function publicationAppAssetUrl(path) {
  const base = publicationUrl(path);
  if (!viewerConfig.invocationRequestId || !base || !base.startsWith('/')) return base;
  const [pathname, query = ''] = base.split('?');
  const params = new URLSearchParams(query);
  params.set('chariox_invocation', viewerConfig.invocationRequestId);
  const serialized = params.toString();
  return serialized ? pathname + '?' + serialized : pathname;
}

function publicationIngressPrefix() {
  const parts = window.location.pathname.split('/').filter(Boolean);
  if (!parts.length) return '';
  if (parts[0] === '~d' && parts[1] && parts[2]) return '/' + parts.slice(0, 3).join('/');
  if (parts[0] === 'publication-ingress' && parts[1] === '~d' && parts[2] && parts[3]) return '/' + parts.slice(0, 4).join('/');
  if (parts[0] === 'publication-ingress' && parts[1]) return '/' + parts.slice(0, 2).join('/');
  if (['.well-known', 'invoke', 'health'].includes(parts[0])) return '';
  const directRouteRoots = Array.isArray(viewerConfig.directRouteRoots) ? viewerConfig.directRouteRoots : [];
  if (directRouteRoots.includes('*') || directRouteRoots.includes(parts[0])) return '';
  const routeFirst = String(viewerConfig.humanPromptTarget?.prefix || '').split('/').filter(Boolean)[0] || '';
  if (routeFirst && parts[0] === routeFirst) return '';
  return '/' + parts[0];
}

})();
`
}

function publicationDirectRouteRoots(publication: WorkflowPublicationConfig): string[] {
  const roots = [
    publication.route,
    ...(publication.agent_app?.routes ?? []).map((route) => route.path),
  ]
    .map((route) => String(route ?? "").split("/").filter(Boolean)[0])
    .filter((root): root is string => Boolean(root))
  return [...new Set(roots)]
}

function promptTargetParts(route: string) {
  const wildcardIndex = route.indexOf("*")
  if (wildcardIndex >= 0) return { prefix: route.slice(0, wildcardIndex), suffix: route.slice(wildcardIndex + 1) }
  const parameter = route.match(/:[A-Za-z_][A-Za-z0-9_]*/)
  if (parameter?.index !== undefined) {
    return { prefix: route.slice(0, parameter.index), suffix: route.slice(parameter.index + parameter[0].length) }
  }
  const prefix = route.endsWith("/") ? route : `${route}/`
  return { prefix, suffix: "" }
}

function htmlDocument(title: string, body: string) {
  return [
    "<!doctype html>",
    "<html lang=\"en\">",
    "<head>",
    "  <meta charset=\"utf-8\">",
    "  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">",
    "  <link rel=\"icon\" href=\"data:,\">",
    `  <title>${escapeHtml(title)}</title>`,
    "  <style>",
    VIEWER_FONT_FACES,
    "    :root {",
    "      color-scheme: light dark;",
    "      --ink: #25211f; --muted: #685f58; --paper: #f8f7ef; --panel: #fffef5; --desktop: #ffffeb; --line: #ccc5bc;",
    "      --accent: #75513c; --on-accent: #25211f; --action-fill: #25211f; --action-label: #fffef5;",
    "      --warning: #c2410c; --surface-selected: #eee5dc; --surface-hover: color-mix(in srgb, var(--ink) 5.5%, transparent);",
    "      --status-idle: #38a970; --status-unread: #438bd3; --status-waiting: #e0872a; --danger: #bf4038;",
    "      --ui-font: \"Instrument Sans\", \"Avenir Next\", sans-serif;",
    "      --mono-font: \"SFMono-Regular\", Consolas, monospace;",
    "      --ui-text: 14px; --ui-text-small: 12px;",
    "      --top-h: 34px; --density-row: 30px; --density-row-compact: 28px; --touch-target: 44px;",
    "      --density-pad-block: 4px; --density-pad-inline: 8px; --density-gap: 8px; --density-radius: 8px;",
    "      --rule: 1px solid var(--line);",
    "      --window-shadow: 0 12px 32px rgba(27, 21, 18, 0.16), 0 2px 6px rgba(27, 21, 18, 0.08);",
    "      --trace-width: min(44vw, 45rem);",
    "    }",
    "    @media (prefers-color-scheme: dark) {",
    "      :root:not([data-theme=light]) {",
    "        --ink: #cdd6f4; --muted: #a6adc8; --paper: #181825; --panel: #242438; --desktop: #11111b; --line: #4c4f69;",
    "        --accent: #b4befe; --on-accent: #181825; --action-fill: #cba6f7; --action-label: #181825;",
    "        --warning: #f9e2af; --surface-selected: #383a4c;",
    "        --status-idle: #a6e3a1; --status-unread: #89b4fa; --status-waiting: #f9e2af; --danger: #f38ba8;",
    "        --window-shadow: 0 16px 40px rgba(0, 0, 0, 0.56), 0 2px 8px rgba(0, 0, 0, 0.36);",
    "      }",
    "    }",
    "    :root[data-theme=dark] {",
    "      --ink: #cdd6f4; --muted: #a6adc8; --paper: #181825; --panel: #242438; --desktop: #11111b; --line: #4c4f69;",
    "      --accent: #b4befe; --on-accent: #181825; --action-fill: #cba6f7; --action-label: #181825;",
    "      --warning: #f9e2af; --surface-selected: #383a4c;",
    "      --status-idle: #a6e3a1; --status-unread: #89b4fa; --status-waiting: #f9e2af; --danger: #f38ba8;",
    "      --window-shadow: 0 16px 40px rgba(0, 0, 0, 0.56), 0 2px 8px rgba(0, 0, 0, 0.36);",
    "    }",
    "    * { box-sizing: border-box; }",
    "    [hidden] { display: none !important; }",
    "    html, body { height: 100%; }",
    "    body { margin: 0; overflow: hidden; font-family: var(--ui-font); font-size: var(--ui-text); line-height: 1.43; background: var(--paper); color: var(--ink); }",
    "    button, textarea, input { font: inherit; color: inherit; }",
    "    button { cursor: pointer; }",
    "    .sr-only { position: absolute; width: 1px; height: 1px; padding: 0; margin: -1px; overflow: hidden; clip: rect(0,0,0,0); white-space: nowrap; border: 0; }",
    "    .publication-viewer { display: grid; grid-template: minmax(0,1fr) / minmax(0,1fr); width: 100vw; height: 100vh; background: var(--paper); }",
    "    .publication-viewer.has-traces { grid-template-columns: minmax(22rem,1fr) 1px minmax(19rem,var(--trace-width)); }",
    "    .publication-viewer.has-traces.has-composer { grid-template-rows: minmax(0,1fr) auto; }",
    "    .publication-viewer.is-output-only, .publication-viewer.is-output-only.has-traces, .publication-viewer.is-output-only.has-traces.has-composer { grid-template: minmax(0,1fr) / minmax(0,1fr); }",
    "    .publication-viewer.is-output-only .output-pane { grid-column: 1; grid-row: 1; }",
    "    .publication-viewer.is-output-only .rail-resizer, .publication-viewer.is-output-only .trace-rail, .publication-viewer.is-output-only .invoke-form { display: none; }",
    "    .output-pane { grid-column: 1; grid-row: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; background: var(--desktop); }",
    "    .publication-viewer.has-traces .output-pane { grid-row: 1 / -1; }",
    "    .viewer-bar, .trace-bar { min-height: calc(var(--top-h) + var(--density-gap) * 2); padding: calc(var(--density-pad-block) * 2) calc(var(--density-pad-inline) * 2); border-bottom: var(--rule); display: flex; align-items: center; justify-content: space-between; gap: calc(var(--density-gap) * 1.5); background: var(--paper); }",
    "    h1, h2 { margin: 0; font-size: var(--ui-text); font-weight: 600; line-height: 1.3; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }",
    "    .run-state { display: inline-flex; align-items: center; gap: var(--density-gap); color: var(--muted); font-size: var(--ui-text-small); min-width: 0; }",
    "    .run-state[data-state=error] { color: var(--danger); }",
    "    #run-dot { display: inline-block; width: calc(var(--density-gap) * 1.25); height: calc(var(--density-gap) * 1.25); flex: 0 0 auto; border-radius: 50%; border: 2px solid color-mix(in srgb, var(--ink) 22%, transparent); border-top-color: var(--ink); animation: spin 720ms linear infinite; }",
    "    #queue-status { position: absolute; top: calc(var(--top-h) + var(--density-gap) * 2.5); left: calc(var(--density-pad-inline) * 2); z-index: 2; margin: 0; padding: var(--density-pad-block) var(--density-pad-inline); background: var(--panel); border: var(--rule); border-color: color-mix(in srgb, var(--warning) 45%, var(--line)); border-radius: var(--density-radius); color: var(--warning); font-size: var(--ui-text-small); }",
    "    .output-surface { min-height: 0; flex: 1; position: relative; overflow: auto; }",
    "    .empty-state, .error-state { position: absolute; inset: 0; display: grid; place-content: center; text-align: center; padding: calc(var(--density-gap) * 3); color: var(--muted); }",
    "    .empty-state span { color: var(--ink); font-size: var(--ui-text); font-weight: 600; }",
    "    .empty-state p { margin: var(--density-pad-block) 0 0; max-width: 24rem; font-size: var(--ui-text-small); line-height: 1.5; }",
    "    .error-state { color: var(--danger); font-size: var(--ui-text); }",
    "    #output { margin: 0; min-height: 100%; padding: calc(var(--density-gap) * 2.5); font-family: var(--ui-font); font-size: var(--ui-text); line-height: 1.58; white-space: pre-wrap; overflow-wrap: anywhere; color: var(--ink); }",
    "    .html-output { width: 100%; height: 100%; min-height: 0; background: var(--panel); }",
    "    .html-output iframe { display: block; width: 100%; height: 100%; border: 0; background: var(--panel); }",
    "    .rail-resizer { grid-column: 2; grid-row: 1 / -1; position: relative; background: var(--line); cursor: col-resize; touch-action: none; z-index: 3; }",
    "    .rail-resizer::after { content: ''; position: absolute; inset: 0 calc(var(--density-pad-block) * -1); }",
    "    .rail-resizer:focus-visible, .rail-resizer:hover { background: var(--accent); outline: none; }",
    "    body.is-resizing-rail { cursor: col-resize; user-select: none; }",
    "    body.is-resizing-rail iframe { pointer-events: none; }",
    "    .trace-rail { grid-column: 3; grid-row: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; background: var(--paper); }",
    "    .trace-bar { flex: 0 0 auto; }",
    "    .trace-selector { display: none; gap: var(--density-pad-block); padding: var(--density-gap); border-bottom: var(--rule); overflow-x: auto; }",
    "    .trace-selector button { min-height: var(--density-row-compact); border: var(--rule); border-radius: var(--density-radius); padding: var(--density-pad-block) calc(var(--density-pad-inline) * 1.25); background: var(--panel); color: var(--muted); font-size: var(--ui-text-small); white-space: nowrap; }",
    "    .trace-selector button:hover { background: var(--surface-hover); color: var(--ink); }",
    "    .trace-selector button[aria-pressed=true] { border-color: var(--accent); color: var(--ink); background: var(--surface-selected); font-weight: 600; }",
    "    .trace-grid { min-height: 0; flex: 1; display: grid; grid-template-columns: repeat(2,minmax(14rem,1fr)); gap: var(--density-gap); padding: var(--density-gap); overflow: auto; }",
    "    .trace-agent-pane { min-height: 16rem; display: grid; grid-template-rows: auto minmax(0,1fr); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); overflow: hidden; }",
    "    .trace-agent-pane:only-child { grid-column: 1 / -1; }",
    "    .trace-agent-pane > header { min-height: var(--top-h); padding: var(--density-pad-block) calc(var(--density-pad-inline) * 1.25); display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); background: var(--paper); border-bottom: var(--rule); font-size: var(--ui-text); }",
    "    .trace-feed { min-height: 0; overflow: auto; padding: var(--density-gap); display: flex; flex-direction: column; gap: var(--density-gap); }",
    "    .trace-empty { margin: auto; color: var(--muted); font-size: var(--ui-text-small); }",
    "    .trace-item { flex: 0 0 auto; border: var(--rule); border-radius: var(--density-radius); background: var(--paper); overflow: hidden; }",
    "    .trace-meta { padding: var(--density-pad-block) var(--density-pad-inline); border-bottom: var(--rule); display: flex; justify-content: space-between; align-items: center; gap: var(--density-gap); color: var(--muted); font-size: var(--ui-text-small); }",
    "    .trace-meta strong { color: var(--ink); font-weight: 600; }",
    "    .trace-user_prompt { background: var(--surface-selected); }",
    "    .trace-prose { padding: var(--density-gap) calc(var(--density-pad-inline) * 1.25); font-family: var(--ui-font); font-size: var(--ui-text); line-height: 1.5; color: var(--ink); overflow-wrap: anywhere; }",
    "    .trace-prose p { margin: 0 0 var(--density-gap); }",
    "    .trace-prose p:last-child { margin-bottom: 0; }",
    "    .trace-prose h3, .trace-prose h4, .trace-prose h5 { margin: 0 0 var(--density-pad-block); font-size: var(--ui-text); font-weight: 600; line-height: 1.35; color: var(--ink); }",
    "    .trace-prose ul, .trace-prose ol { margin: 0 0 var(--density-gap); padding-left: 1.25rem; }",
    "    .trace-prose li + li { margin-top: var(--density-pad-block); }",
    "    .trace-prose code { padding: 0 var(--density-pad-block); border: var(--rule); border-radius: calc(var(--density-radius) / 2); background: var(--panel); font-family: var(--mono-font); font-size: var(--ui-text-small); color: var(--accent); }",
    "    .trace-code { margin: 0; padding: var(--density-gap) calc(var(--density-pad-inline) * 1.25); background: var(--panel); font-family: var(--mono-font); font-size: var(--ui-text-small); line-height: 1.48; white-space: pre-wrap; overflow-wrap: anywhere; color: var(--ink); }",
    "    .invoke-form { min-width: 0; padding: var(--density-gap); border-top: var(--rule); background: var(--paper); }",
    "    .composer-error { margin: 0 0 var(--density-pad-block); padding: 0 var(--density-pad-block); color: var(--danger); font-size: var(--ui-text-small); }",
    "    .invoke-box { display: flex; flex-direction: column; gap: var(--density-pad-block); padding: var(--density-gap); border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block) * 1.5); background: var(--panel); box-shadow: var(--window-shadow); }",
    "    .invoke-box:focus-within { border-color: var(--accent); }",
    "    .attached-files { display: flex; flex-wrap: wrap; gap: var(--density-pad-block); padding: 0 var(--density-pad-block); }",
    "    .attached-file-chip { display: inline-flex; align-items: center; max-width: 100%; padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--surface-selected); color: var(--ink); font-size: var(--ui-text-small); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }",
    "    .invoke-row { min-width: 0; display: flex; align-items: flex-end; gap: var(--density-gap); }",
    "    .composer-under-traces { grid-column: 3; grid-row: 2; }",
    "    .composer-under-output { grid-column: 1; grid-row: 2; }",
    "    .publication-viewer:not(.has-traces).has-composer { grid-template-rows: minmax(0,1fr) auto; }",
    "    textarea { flex: 1 1 auto; min-width: 0; min-height: var(--density-row); max-height: 9rem; margin: 0; padding: calc((var(--density-row) - 1.43em) / 2) var(--density-pad-block); border: 0; background: transparent; outline: none; resize: none; overflow-y: auto; line-height: 1.43; color: var(--ink); }",
    "    textarea::placeholder { color: var(--muted); }",
    "    .attach-button, .invoke-form button { flex: 0 0 auto; width: var(--density-row); height: var(--density-row); padding: 0; border: 0; background: transparent; display: grid; place-items: center; border-radius: 999px; }",
    "    .invoke-icon { width: var(--density-row); height: var(--density-row); display: grid; place-items: center; border-radius: 999px; }",
    "    .attach-button { position: relative; color: var(--muted); cursor: pointer; }",
    "    .attach-button input { position: absolute; width: 1px; height: 1px; opacity: 0; pointer-events: none; }",
    "    .attach-button:hover .invoke-icon { background: var(--surface-hover); color: var(--ink); }",
    "    .attach-button:focus-within .invoke-icon { outline: 2px solid var(--accent); outline-offset: 1px; color: var(--ink); }",
    "    .invoke-form button { font-size: var(--ui-text); font-weight: 600; }",
    "    .invoke-form button .invoke-icon { background: var(--action-fill); color: var(--action-label); }",
    "    .invoke-form button:hover:not(:disabled) .invoke-icon { opacity: .9; }",
    "    .invoke-form button:focus-visible { outline: none; }",
    "    .invoke-form button:focus-visible .invoke-icon { outline: 2px solid var(--accent); outline-offset: 2px; }",
    "    .invoke-form button:disabled { cursor: default; }",
    "    .invoke-form button:disabled .invoke-icon { opacity: .45; }",
    "    .trace-rail.is-narrow .trace-selector { display: flex; }",
    "    .trace-rail.is-narrow .trace-grid { display: block; overflow: hidden; }",
    "    .trace-rail.is-narrow .trace-agent-pane { display: none; height: 100%; min-height: 0; }",
    "    .trace-rail.is-narrow .trace-agent-pane.is-selected { display: grid; }",
    "    @keyframes spin { from { transform: rotate(0deg); } to { transform: rotate(1turn); } }",
    "    @media (prefers-reduced-motion: reduce) { #run-dot { animation: none; } }",
    "    @media (max-width: 760px) {",
    "      .attach-button, .invoke-form button { width: var(--touch-target); height: var(--touch-target); }",
    "      .invoke-icon { width: var(--top-h); height: var(--top-h); }",
    "      textarea { min-height: var(--touch-target); padding: calc((var(--touch-target) - 1.43em) / 2) var(--density-pad-block); }",
    "      .trace-selector button { min-height: var(--touch-target); min-width: var(--touch-target); }",
    "      .publication-viewer, .publication-viewer.has-traces, .publication-viewer.has-traces.has-composer { height: 100dvh; grid-template-columns: 1fr; grid-template-rows: minmax(0,1fr) minmax(0,1fr) auto; }",
    "      .publication-viewer:not(.has-traces).has-composer { grid-template-rows: minmax(0,1fr) auto; }",
    "      .output-pane, .publication-viewer.has-traces .output-pane { grid-column: 1; grid-row: 1; min-height: 0; }",
    "      .rail-resizer { display: none; }",
    "      .trace-rail { grid-column: 1; grid-row: 2; min-height: 0; border-top: var(--rule); }",
    "      .composer-under-traces, .composer-under-output { grid-column: 1; grid-row: 3; }",
    "      .composer-under-output { grid-row: 2; }",
    "      .trace-selector { display: flex; }",
    "      .trace-grid { display: block; overflow: hidden; }",
    "      .trace-agent-pane { display: none; height: 100%; min-height: 0; }",
    "      .trace-agent-pane.is-selected { display: grid; }",
    "    }",
    "  </style>",
    "</head>",
    "<body>",
    body,
    "</body>",
    "</html>",
    "",
  ].join("\n")
}

function safeJson(value: unknown) {
  return JSON.stringify(value).replace(/</g, "\\u003c")
}

function escapeHtml(value: string) {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/\"/g, "&quot;")
}
