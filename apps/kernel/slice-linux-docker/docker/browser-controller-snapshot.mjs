// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { assertNotCancelled, raceNotCancelled } from "./browser-controller-actions.mjs";

const DEFAULT_MAX_NODES = 5_000;
const DEFAULT_MAX_STRING_LENGTH = 2_048;
const DEFAULT_MAX_ATTRIBUTES = 32;
const DEFAULT_MAX_FRAMES = 64;

export class BrowserSnapshotError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "BrowserSnapshotError";
    this.code = code;
  }
}

export async function captureBrowserSnapshot({
  connection,
  sessionId,
  targetId,
  documentId,
  browserGeneration,
  snapshotRevision,
  limits = {},
  protectedValues = [],
  signal,
}) {
  // MP-08/MP-10/MP-11: scrub the raw CDP strings before compaction can
  // truncate an echoed value and make exact-value redaction impossible.
  const rawConnection = connection;
  connection = {
    send: async (method, ...args) => {
      assertNotCancelled(signal);
      const reply = signal
        ? await raceNotCancelled(rawConnection.send(method, args[0] ?? {}, args[1], { ...args[2], signal }), signal)
        : await rawConnection.send(method, ...args);
      assertNotCancelled(signal);
      return redactSnapshotReply(method, reply, protectedValues);
    },
  };
  const options = snapshotLimits(limits);
  const { frames, truncated: framesTruncated } = snapshotFrames(
    await assertCurrentDocument(connection, sessionId, targetId, documentId),
    options.maxFrames,
  );
  const [accessibility, dom, metrics] = await Promise.all([
    captureFrameAccessibility(connection, sessionId, frames, options),
    connection.send(
      "DOMSnapshot.captureSnapshot",
      {
        computedStyles: [],
        includeDOMRects: true,
        includePaintOrder: false,
      },
      sessionId,
    ),
    connection.send("Page.getLayoutMetrics", {}, sessionId).catch(() => null),
  ]);
  const { frames: currentFrames } = snapshotFrames(
    await assertCurrentDocument(connection, sessionId, targetId, documentId),
    options.maxFrames,
  );
  if (JSON.stringify(frames) !== JSON.stringify(currentFrames)) {
    throw new BrowserSnapshotError(
      "stale_document_reference",
      "browser frame tree changed during snapshot capture",
    );
  }
  const compactedDom = compactDomSnapshot(dom, options, accessibility.nodes, snapshotLayoutScale(metrics));
  return {
    browser_generation: browserGeneration,
    target_id: targetId,
    document_id: documentId,
    snapshot_revision: snapshotRevision,
    accessibility_nodes: accessibility.nodes,
    accessibility_truncated: accessibility.truncated || framesTruncated,
    ...compactedDom,
  };
}

// A protected value shorter than this is redacted only as a whole word of visible text, so it never
// rewrites a URL, an id, a selector or a longer word (kernel: BARE_WORD_CHARS in room_secret_observation/spelling.rs).
const BARE_WORD_CHARS = 8;

// MD-N2 / MP-08/MP-10/MP-11: one variant policy for raw span protection
// and ordinary observation redaction, including kernel-replayed retired values.
// Each spelling says whether it matches as a whole word only; one that any long value also produces matches anywhere.
export function observationSpellings(protectedValues) {
  const spellings = new Map();
  for (const secret of protectedValues) {
    if (typeof secret !== "string" || !secret) continue;
    const wholeWord = [...secret].length < BARE_WORD_CHARS;
    for (const variant of [secret, secret.toLowerCase(), secret.toUpperCase(),
      encodeURIComponent(secret), encodeURIComponent(secret).toLowerCase(),
      JSON.stringify(secret).slice(1, -1),
      secret.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;").replaceAll("'", "&#39;"),
      Buffer.from(secret).toString("base64"), Buffer.from(secret).toString("base64url"),
      Buffer.from(secret).toString("hex"), Buffer.from(secret).toString("hex").toUpperCase()]) {
      spellings.set(variant, (spellings.get(variant) ?? true) && wholeWord);
    }
  }
  return [...spellings].map(([text, wholeWord]) => ({ text, wholeWord })).sort((a, b) => b.text.length - a.text.length);
}

export function observationProtectedVariants(protectedValues) {
  return observationSpellings(protectedValues).map(({ text }) => text);
}

const EDGE_BEFORE = "\"'`([{<>,;|*!:";
const EDGE_AFTER = "\"'`)]}<>,;|*!?:";

/** The match [start, end) stands alone in prose: no letter, digit, `_`, `-`, `.`, `/` or other URL, id or selector character touches it. */
function isWholeWord(text, start, end) {
  const before = text[start - 1];
  const next = text[end];
  const edgeBefore = before === undefined || /\s/u.test(before) || EDGE_BEFORE.includes(before);
  const edgeAfter = next === undefined || /\s/u.test(next) || EDGE_AFTER.includes(next)
    || (next === "." && (text[end + 1] === undefined || /\s/u.test(text[end + 1])));
  return edgeBefore && edgeAfter;
}

/** Whether `redactText` would change `input`, without building the redacted copy. */
export function containsProtected(input, spellings) {
  for (const { text, wholeWord } of spellings) {
    if (!wholeWord) { if (input.includes(text)) return true; continue; }
    for (let found = input.indexOf(text); found !== -1; found = input.indexOf(text, found + text.length)) {
      if (isWholeWord(input, found, found + text.length)) return true;
    }
  }
  return false;
}

function redactText(input, spellings) {
  for (const { text, wholeWord } of spellings) {
    if (!wholeWord) { input = input.replaceAll(text, "[redacted]"); continue; }
    let out = "", at = 0, found;
    while ((found = input.indexOf(text, at)) !== -1) {
      const end = found + text.length;
      out += input.slice(at, found) + (isWholeWord(input, found, end) ? "[redacted]" : input.slice(found, end));
      at = end;
    }
    input = out + input.slice(at);
  }
  return input;
}

export function redactObservation(value, protectedValues) {
  return observationScrubber(protectedValues)(value);
}

// Inventory replies have a fixed schema. Only these fields originate on the
// page; rewriting keys, enums or opaque IDs would break the next browser action.
export function redactBrowserState(state, protectedValues) {
  const scrub = observationScrubber(protectedValues);
  const result = { ...state };
  if (Object.hasOwn(result, 'history_url')) result.history_url = scrub(result.history_url);
  for (const [collection, fields] of [
    ['tabs', ['title', 'url', 'back_url', 'forward_url']],
    ['dialogs', ['message', 'default_prompt', 'origin']],
    ['downloads', ['name', 'path']],
  ]) {
    if (!Array.isArray(result[collection])) continue;
    result[collection] = result[collection].map(item => {
      const clean = { ...item };
      for (const field of fields) {
        if (collection === 'dialogs' && field === 'message' && clean.kind === 'permission') continue;
        if (Object.hasOwn(clean, field)) clean[field] = scrub(clean[field]);
      }
      return clean;
    });
  }
  return result;
}

function observationScrubber(protectedValues) {
  const ordered = observationSpellings(protectedValues);
  const scrub = (input) => {
    if (typeof input === "string") return redactText(input, ordered);
    if (Array.isArray(input)) return input.map(scrub);
    if (input && typeof input === "object") return Object.fromEntries(
      Object.entries(input).map(([key, child]) => [scrub(key), scrub(child)]),
    );
    return input;
  };
  return scrub;
}

// CDP keys, IDs, roles and enums are the transport contract. Only strings that
// compaction exposes as page text pass through known-value redaction.
function redactSnapshotReply(method, reply, protectedValues) {
  if (method === "Page.getFrameTree" || method === "Page.getLayoutMetrics") return reply;
  const spellings = observationSpellings(protectedValues);
  if (spellings.length === 0) return reply;
  const text = value => redactText(value, spellings);
  const result = structuredClone(reply);
  if (method === "Accessibility.getFullAXTree") {
    for (const node of result.nodes ?? []) {
      for (const field of ["name", "description", "value"]) {
        if (typeof node[field]?.value === "string") node[field].value = text(node[field].value);
      }
    }
  } else if (method === "DOMSnapshot.captureSnapshot") {
    // A CDP string can be shared by page text slots. Give each
    // observed text slot its own redacted index instead of rewriting the pool.
    const strings = result.strings ?? [];
    const sourceLength = strings.length;
    const textIndex = index => {
      if (!Number.isSafeInteger(index) || index < 0 || index >= sourceLength) return index;
      const redacted = text(strings[index]);
      if (redacted === strings[index]) return index;
      strings.push(redacted);
      return strings.length - 1;
    };
    for (const document of result.documents ?? []) {
      document.documentURL = textIndex(document.documentURL);
      const nodes = document.nodes ?? {};
      nodes.nodeName = (nodes.nodeName ?? []).map(textIndex);
      nodes.nodeValue = (nodes.nodeValue ?? []).map(textIndex);
      nodes.attributes = (nodes.attributes ?? []).map(indexes => indexes.map(textIndex));
    }
  }
  return result;
}

// The compact snapshot is a fixed schema too. Attribute maps alone carry
// page-owned keys; identifiers and announced control states remain intact.
export function redactSnapshot(snapshot, protectedValues) {
  if (observationSpellings(protectedValues).length === 0) return snapshot;
  const text = observationScrubber(protectedValues);
  return {
    ...snapshot,
    accessibility_nodes: snapshot.accessibility_nodes.map(node => ({...node,
      name: text(node.name), description: text(node.description), value: text(node.value)})),
    dom_documents: (snapshot.dom_documents ?? []).map(document => ({...document, url: text(document.url)})),
    dom_nodes: snapshot.dom_nodes.map(node => ({...node, node_name: text(node.node_name), text: text(node.text), attributes: text(node.attributes)})),
  };
}

function snapshotLimits(rawLimits) {
  return {
    maxNodes: positiveBound(rawLimits.maxNodes, DEFAULT_MAX_NODES),
    maxStringLength: positiveBound(
      rawLimits.maxStringLength,
      DEFAULT_MAX_STRING_LENGTH,
    ),
    maxAttributes: positiveBound(
      rawLimits.maxAttributes,
      DEFAULT_MAX_ATTRIBUTES,
    ),
    maxFrames: positiveBound(rawLimits.maxFrames, DEFAULT_MAX_FRAMES),
  };
}

function positiveBound(value, fallback) {
  return Number.isSafeInteger(value) && value > 0
    ? Math.min(value, fallback)
    : fallback;
}

async function assertCurrentDocument(connection, sessionId, targetId, documentId) {
  const frameTree = await connection.send("Page.getFrameTree", {}, sessionId);
  const currentDocumentId = frameTree?.frameTree?.frame?.loaderId;
  if (currentDocumentId !== documentId) {
    throw new BrowserSnapshotError(
      "stale_document_reference",
      `browser target ${JSON.stringify(targetId)} moved from document ${JSON.stringify(documentId)} to ${JSON.stringify(currentDocumentId ?? null)}`,
    );
  }
  return frameTree?.frameTree;
}

// A page with more frames than the bound is read up to it; `truncated` says that frames were left out.
function snapshotFrames(frameTree, maxFrames) {
  const pending = [frameTree];
  const frames = [];
  let truncated = false;
  while (pending.length) {
    const tree = pending.shift();
    if (frames.length >= maxFrames) { truncated = true; break; }
    frames.push({ id: tree?.frame?.id, loaderId: tree?.frame?.loaderId });
    pending.push(...(tree?.childFrames ?? []));
  }
  return { frames, truncated };
}

// Reports whether it cut the tree at the node bound, since dropped and
// duplicate nodes can leave fewer nodes than the bound after a cut.
async function captureFrameAccessibility(connection, sessionId, frames, options) {
  const nodes = [];
  const seen = new Set();
  let truncated = false;
  for (const frame of frames) {
    if (nodes.length >= options.maxNodes) {
      truncated = true;
      break;
    }
    const tree = await connection.send(
      "Accessibility.getFullAXTree",
      frame.id ? { frameId: frame.id } : {},
      sessionId,
    );
    const remaining = options.maxNodes - nodes.length;
    if (Array.isArray(tree?.nodes) && tree.nodes.length > remaining) truncated = true;
    // AX node IDs belong to each frame's tree. Resolve their relationships
    // before joining frames through the shared backend DOM references.
    for (const node of compactAccessibilityNodes(tree?.nodes, { ...options, maxNodes: remaining })) {
      if (!seen.has(node.node_ref)) {
        seen.add(node.node_ref);
        nodes.push(node);
      }
    }
  }
  return { nodes, truncated };
}

function compactAccessibilityNodes(rawNodes, options) {
  const nodes = Array.isArray(rawNodes) ? rawNodes.slice(0, options.maxNodes) : [];
  const referenceByNodeId = new Map();
  for (const node of nodes) {
    const reference = backendNodeReference(node?.backendDOMNodeId);
    if (reference && typeof node?.nodeId === "string") {
      referenceByNodeId.set(node.nodeId, reference);
    }
  }
  return nodes.flatMap((node) => {
    const nodeRef = backendNodeReference(node?.backendDOMNodeId);
    if (!nodeRef) {
      return [];
    }
    const properties = new Map(
      (Array.isArray(node?.properties) ? node.properties : [])
        .filter((property) => typeof property?.name === "string")
        .map((property) => [property.name, property?.value?.value]),
    );
    const role = compactString(node?.role?.value, options.maxStringLength);
    const protectedValue =
      properties.get("protected") === true ||
      role.toLowerCase().includes("password");
    const rawValue = compactString(node?.value?.value, options.maxStringLength);
    return [{
      node_ref: nodeRef,
      parent_ref: referenceByNodeId.get(node?.parentId) ?? null,
      child_refs: (Array.isArray(node?.childIds) ? node.childIds : [])
        .map((childId) => referenceByNodeId.get(childId))
        .filter(Boolean),
      role,
      name: compactString(node?.name?.value, options.maxStringLength),
      description: compactString(
        node?.description?.value,
        options.maxStringLength,
      ),
      value: protectedValue && rawValue ? "[redacted]" : rawValue,
      ignored: node?.ignored === true,
      disabled: properties.get("disabled") === true,
      focused: properties.get("focused") === true,
      states: announcedStates(properties),
    }];
  });
}

// The control states a screen reader announces, named as the kernel expects.
function announcedStates(properties) {
  const tristate = (name, on, off) => {
    const value = properties.get(name);
    if (value === undefined) return [];
    if (value === "mixed") return ["mixed"];
    return [value === true || value === "true" ? on : off];
  };
  const invalid = properties.get("invalid");
  return [
    ...tristate("checked", "checked", "not checked"),
    ...tristate("pressed", "pressed", "not pressed"),
    ...(properties.has("expanded") ? [properties.get("expanded") === true ? "expanded" : "collapsed"] : []),
    ...(properties.get("selected") === true ? ["selected"] : []),
    ...(properties.get("required") === true ? ["required"] : []),
    ...(invalid !== undefined && invalid !== false && invalid !== "false" ? ["invalid"] : []),
  ];
}

// Chromium's DOMSnapshot.captureSnapshot scales layout bounds and scroll offsets by the
// physical device scale factor when launched with --force-device-scale-factor (or on HiDPI
// displays), while browser input and find's click contract use CSS viewport pixels.
function snapshotLayoutScale(metrics) {
  const layoutWidth = metrics?.layoutViewport?.clientWidth;
  const cssWidth = metrics?.cssLayoutViewport?.clientWidth;
  if (Number.isFinite(layoutWidth) && Number.isFinite(cssWidth) && layoutWidth > 0 && cssWidth > 0) {
    const scale = layoutWidth / cssWidth;
    if (Number.isFinite(scale) && scale > 0) return scale;
  }
  return 1;
}

function compactDomSnapshot(rawSnapshot, options, accessibilityNodes, layoutScale = 1) {
  const strings = Array.isArray(rawSnapshot?.strings) ? rawSnapshot.strings : [];
  const documents = Array.isArray(rawSnapshot?.documents)
    ? rawSnapshot.documents
    : [];
  const documentCount = Math.min(documents.length, options.maxNodes);
  // Reserve space for observed AX nodes so a late modal remains authorizable
  // when decorative markup exhausts the DOM budget (for example SVG paths).
  const observed = new Set(accessibilityNodes.map(node => node.node_ref));
  let remainingObserved = documents.slice(0, documentCount).reduce((count, document) => count +
    (document?.nodes?.backendNodeId ?? []).filter(id => observed.has(backendNodeReference(id))).length, 0);
  const compacted = [];
  const ownerByDocumentIndex = new Map();
  const shadowRoots = [];
  for (let documentIndex = 0; documentIndex < documentCount; documentIndex += 1) {
    const document = documents[documentIndex];
    if (compacted.length >= options.maxNodes) {
      break;
    }
    const nodes = document?.nodes ?? {};
    const backendNodeIds = Array.isArray(nodes.backendNodeId)
      ? nodes.backendNodeId
      : [];
    const layoutBounds = boundsByNodeIndex(document?.layout, layoutScale);
    const contentDocuments = rareDataByIndex(nodes.contentDocumentIndex);
    const shadowRootTypes = rareDataByIndex(nodes.shadowRootType);
    const retainedAncestor = [];
    for (
      let nodeIndex = 0;
      nodeIndex < backendNodeIds.length && compacted.length < options.maxNodes;
      nodeIndex += 1
    ) {
      const parentIndex = arrayValue(nodes.parentIndex, nodeIndex);
      const parentRef = Number.isSafeInteger(parentIndex)
        ? retainedAncestor[parentIndex] ?? null : null;
      retainedAncestor[nodeIndex] = parentRef;
      const nodeRef = backendNodeReference(backendNodeIds[nodeIndex]);
      if (!nodeRef) {
        continue;
      }
      if (observed.has(nodeRef)) remainingObserved -= 1;
      else if (compacted.length >= options.maxNodes - remainingObserved) continue;
      retainedAncestor[nodeIndex] = nodeRef;
      const nodeType = arrayValue(nodes.nodeType, nodeIndex);
      const nodeName = snapshotString(
        strings,
        arrayValue(nodes.nodeName, nodeIndex),
        options.maxStringLength,
      );
      const text =
        nodeType === 3 || nodeType === 4
          ? snapshotString(
              strings,
              arrayValue(nodes.nodeValue, nodeIndex),
              options.maxStringLength,
            )
          : "";
      const contentDocumentIndex = contentDocuments.get(nodeIndex);
      if (
        Number.isSafeInteger(contentDocumentIndex) &&
        contentDocumentIndex >= 0 &&
        contentDocumentIndex < documentCount
      ) {
        ownerByDocumentIndex.set(contentDocumentIndex, nodeRef);
      }
      const shadowRootTypeIndex = shadowRootTypes.get(nodeIndex);
      const shadowRootType = snapshotString(
        strings,
        shadowRootTypeIndex,
        options.maxStringLength,
      );
      if (shadowRootType) {
        shadowRoots.push({
          node_ref: nodeRef,
          shadow_root_type: shadowRootType,
        });
      }
      compacted.push({
        node_ref: nodeRef,
        parent_ref: parentRef,
        document_index: documentIndex,
        node_type: Number.isSafeInteger(nodeType) ? nodeType : 0,
        node_name: nodeName,
        text,
        attributes: compactAttributes(
          strings,
          arrayValue(nodes.attributes, nodeIndex),
          nodeName,
          options,
        ),
        bounds: layoutBounds.get(nodeIndex) ?? null,
      });
    }
  }
  return {
    dom_documents: documents.slice(0, documentCount).map((document, documentIndex) => ({
      document_index: documentIndex,
      url: snapshotString(
        strings,
        document?.documentURL,
        options.maxStringLength,
      ),
      owner_node_ref: ownerByDocumentIndex.get(documentIndex) ?? null,
      // Bounds are CSS page coordinates; a click point is bounds minus this offset.
      scroll: {
        x: finiteOrZero(document?.scrollOffsetX) / layoutScale,
        y: finiteOrZero(document?.scrollOffsetY) / layoutScale,
      },
    })),
    shadow_roots: shadowRoots,
    dom_nodes: compacted,
  };
}

function rareDataByIndex(rawData) {
  const indexes = Array.isArray(rawData?.index) ? rawData.index : [];
  const values = Array.isArray(rawData?.value) ? rawData.value : [];
  const result = new Map();
  for (let offset = 0; offset < indexes.length && offset < values.length; offset += 1) {
    const nodeIndex = indexes[offset];
    if (Number.isSafeInteger(nodeIndex)) {
      result.set(nodeIndex, values[offset]);
    }
  }
  return result;
}

function boundsByNodeIndex(layout, scale = 1) {
  const result = new Map();
  const nodeIndices = Array.isArray(layout?.nodeIndex) ? layout.nodeIndex : [];
  const bounds = Array.isArray(layout?.bounds) ? layout.bounds : [];
  for (let index = 0; index < nodeIndices.length; index += 1) {
    const nodeIndex = nodeIndices[index];
    const rawBounds = bounds[index];
    if (
      !Number.isSafeInteger(nodeIndex) ||
      !Array.isArray(rawBounds) ||
      rawBounds.length < 4 ||
      !rawBounds.slice(0, 4).every(Number.isFinite)
    ) {
      continue;
    }
    result.set(nodeIndex, {
      x: rawBounds[0] / scale,
      y: rawBounds[1] / scale,
      width: rawBounds[2] / scale,
      height: rawBounds[3] / scale,
    });
  }
  return result;
}

function compactAttributes(strings, rawAttributes, nodeName, options) {
  const attributes = {};
  const indexes = Array.isArray(rawAttributes) ? rawAttributes : [];
  for (
    let index = 0;
    index + 1 < indexes.length &&
    Object.keys(attributes).length < options.maxAttributes;
    index += 2
  ) {
    const name = snapshotString(
      strings,
      indexes[index],
      options.maxStringLength,
    );
    if (!name) {
      continue;
    }
    const value = snapshotString(
      strings,
      indexes[index + 1],
      options.maxStringLength,
    );
    attributes[name] = shouldRedactAttribute(nodeName, name)
      ? "[redacted]"
      : value;
  }
  return attributes;
}

function shouldRedactAttribute(nodeName, attributeName) {
  const normalizedNodeName = nodeName.toLowerCase();
  const normalizedAttributeName = attributeName.toLowerCase();
  if (
    normalizedAttributeName.includes("password") ||
    normalizedAttributeName.includes("secret") ||
    normalizedAttributeName.includes("token") ||
    normalizedAttributeName === "authorization" ||
    normalizedAttributeName === "cookie"
  ) {
    return true;
  }
  return (
    normalizedAttributeName === "value" &&
    ["input", "textarea", "option"].includes(normalizedNodeName)
  );
}

function backendNodeReference(backendNodeId) {
  return Number.isSafeInteger(backendNodeId) && backendNodeId > 0
    ? `backend:${backendNodeId}`
    : null;
}

function compactString(value, maxLength) {
  if (typeof value !== "string") {
    return "";
  }
  let result = "";
  let byteLength = 0;
  for (const character of value) {
    const codePoint = character.codePointAt(0);
    const characterBytes = codePoint <= 0x7f
      ? 1
      : codePoint <= 0x7ff
        ? 2
        : codePoint <= 0xffff
          ? 3
          : 4;
    if (byteLength + characterBytes > maxLength) {
      break;
    }
    result += character;
    byteLength += characterBytes;
  }
  return result;
}

function snapshotString(strings, index, maxLength) {
  return Number.isSafeInteger(index)
    ? compactString(strings[index], maxLength)
    : "";
}

function arrayValue(value, index) {
  return Array.isArray(value) ? value[index] : undefined;
}

function finiteOrZero(value) {
  return Number.isFinite(value) ? value : 0;
}
