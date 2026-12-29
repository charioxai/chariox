// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import test from "node:test";
import * as observations from "./browser-controller-snapshot.mjs";
const { captureBrowserSnapshot, redactObservation } = observations;

const root = { frame: { id: "root", loaderId: "page-1" }, childFrames: [
  { frame: { id: "child", loaderId: "child-1" } },
] };

function fixture({ after = root, frames = root } = {}) {
  let reads = 0;
  const requestedFrames = [];
  return {
    requestedFrames,
    async send(method, params) {
      if (method === "Page.getFrameTree") return { frameTree: reads++ === 0 ? frames : after };
      if (method === "DOMSnapshot.captureSnapshot") return { documents: [], strings: [] };
      assert.equal(method, "Accessibility.getFullAXTree");
      requestedFrames.push(params.frameId);
      const base = params.frameId === "root" ? 100 : 200;
      // Frame-local AX identifiers deliberately collide across documents.
      return { nodes: [
        { nodeId: "1", backendDOMNodeId: base, childIds: ["2"], role: { value: "textbox" }, name: { value: params.frameId } },
        { nodeId: "2", backendDOMNodeId: base + 1, parentId: "1", role: { value: "StaticText" } },
      ] };
    },
  };
}

const capture = (connection, limits) => captureBrowserSnapshot({
  connection, sessionId: "page", targetId: "target", documentId: "page-1",
  browserGeneration: 1, snapshotRevision: 1, limits,
});

test("snapshot preserves each frame's labels and frame-local AX relationships", async () => {
  const snapshot = await capture(fixture());
  assert.deepEqual(snapshot.accessibility_nodes.map((node) => [node.node_ref, node.parent_ref, node.child_refs]), [
    ["backend:100", null, ["backend:101"]], ["backend:101", "backend:100", []],
    ["backend:200", null, ["backend:201"]], ["backend:201", "backend:200", []],
  ]);
  assert.deepEqual(snapshot.accessibility_nodes.filter((node) => node.role === "textbox").map((node) => node.name), ["root", "child"]);
});

test("accessibility node budget is shared across frames", async () => {
  const connection = fixture();
  const snapshot = await capture(connection, { maxNodes: 2 });
  assert.equal(snapshot.accessibility_nodes.length, 2);
  assert.deepEqual(connection.requestedFrames, ["root"]);
  // The cut is reported even though dropped nodes could leave fewer than the bound.
  assert.equal(snapshot.accessibility_truncated, true);
  assert.equal((await capture(fixture(), {})).accessibility_truncated, false);
});

test("snapshot rejects a child document navigation even when the top document stays unchanged", async () => {
  const after = structuredClone(root);
  after.childFrames[0].frame.loaderId = "child-2";
  await assert.rejects(capture(fixture({ after })), { code: "stale_document_reference" });
});

test("a page with more frames than the bound is read up to it and reported truncated", async () => {
  const connection = fixture();
  const snapshot = await capture(connection, { maxFrames: 1 });
  assert.deepEqual(connection.requestedFrames, ["root"]);
  assert.equal(snapshot.accessibility_truncated, true);
});

test("snapshot carries the control states a screen reader announces", async () => {
  const connection = {
    async send(method, params) {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "root", loaderId: "page-1" } } };
      if (method === "DOMSnapshot.captureSnapshot") return { documents: [], strings: [] };
      const property = (name, value) => ({ name, value: { value } });
      return { nodes: [
        { nodeId: "1", backendDOMNodeId: 1, role: { value: "checkbox" }, properties: [property("checked", "true"), property("required", true)] },
        { nodeId: "2", backendDOMNodeId: 2, role: { value: "checkbox" }, properties: [property("checked", "false")] },
        { nodeId: "3", backendDOMNodeId: 3, role: { value: "button" }, properties: [property("pressed", "mixed"), property("expanded", false)] },
        { nodeId: "4", backendDOMNodeId: 4, role: { value: "textbox" }, properties: [property("invalid", "false"), property("focused", true)] },
        { nodeId: "5", backendDOMNodeId: 5, role: { value: "option" }, properties: [property("selected", true), property("invalid", "true")] },
      ] };
    },
  };
  const snapshot = await capture(connection);
  assert.deepEqual(snapshot.accessibility_nodes.map((node) => node.states), [
    ["checked", "required"], ["not checked"], ["mixed", "collapsed"], [], ["selected", "invalid"],
  ]);
});

test("MP-08/MP-10/MP-11 Vault page-copy AX and DOM are scrubbed before bounded compaction", async () => {
  const syntheticValue = "vault-page-copy-regression-value";
  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "root", loaderId: "page-1" } } };
      if (method === "DOMSnapshot.captureSnapshot") return {
        strings: ["#text", syntheticValue],
        documents: [{ nodes: { backendNodeId: [2], nodeType: [3], nodeName: [0], nodeValue: [1], parentIndex: [-1], attributes: [[]] }, layout: { nodeIndex: [0], bounds: [[0, 0, 200, 20]] } }],
      };
      assert.equal(method, "Accessibility.getFullAXTree");
      return { nodes: [
        { nodeId: "password", backendDOMNodeId: 1, role: { value: "textbox" }, name: { value: "Password" },
          value: { value: syntheticValue }, properties: [{ name: "protected", value: { value: true } }] },
        { nodeId: "echo", backendDOMNodeId: 2, role: { value: "StaticText" }, name: { value: syntheticValue } },
      ] };
    },
  };
  const snapshot = await captureBrowserSnapshot({ connection, sessionId: "page", targetId: "target", documentId: "page-1",
    browserGeneration: 1, snapshotRevision: 1, protectedValues: [syntheticValue], limits: { maxStringLength: 16 } });
  assert.equal(snapshot.accessibility_nodes[0].value, "[redacted]");
  assert.equal(snapshot.accessibility_nodes[1].name, "[redacted]");
  assert.equal(snapshot.dom_nodes[0].text, "[redacted]");
  assert.equal(JSON.stringify(snapshot).includes(syntheticValue.slice(0, 16)), false);
});

test("MP-08/MP-10/MP-11 known-value scrubbing covers nested results, keys and simple transforms", () => {
  const syntheticValue = "Synthetic<value+ä>";
  const variants = [syntheticValue, syntheticValue.toLowerCase(), syntheticValue.toUpperCase(),
    encodeURIComponent(syntheticValue), encodeURIComponent(syntheticValue).toLowerCase(),
    Buffer.from(syntheticValue).toString("base64"), Buffer.from(syntheticValue).toString("base64url"),
    Buffer.from(syntheticValue).toString("hex"), Buffer.from(syntheticValue).toString("hex").toUpperCase(),
    "Synthetic&lt;value+ä&gt;"];
  const result = redactObservation({ [syntheticValue]: variants, nested: { output: syntheticValue } }, [syntheticValue]);
  assert.deepEqual(result["[redacted]"], variants.map(() => "[redacted]"));
  assert.equal(result.nested.output, "[redacted]");
});

// A short password or a mistaken label stays masked in prose but never rewrites a URL, id or longer word.
test("a value under 8 characters is redacted only as a whole word", () => {
  const page = {
    url: "https://dynv6.com/keys#key_token_1",
    path: "https://en.wikipedia.org/wiki/Token?x=1",
    id: "data-Token-field",
    longer: "Tokens and tokenizer, hunter2",
    prose: "Your Token is ready. The password hunter, then Token: ok",
    exact: "hunter",
    end: "type hunter.",
    longInUrl: "https://x.test/a?k=vaudit-long-secret-value-12345",
  };
  const result = observations.redactObservation(page, ["Token", "hunter", "vaudit-long-secret-value-12345"]);
  for (const key of ["url", "path", "id", "longer"]) assert.equal(result[key], page[key], `${key} must be left alone`);
  assert.equal(result.prose, "Your [redacted] is ready. The password [redacted], then [redacted]: ok");
  assert.equal(result.exact, "[redacted]");
  assert.equal(result.end, "type [redacted].");
  assert.equal(result.longInUrl, "https://x.test/a?k=[redacted]", "a long value keeps today's matching");
});

// MP-08 / MP-10 / MP-11: an accidental capture of a schema word must not break the next read.
test("capturing a schema label preserves snapshot fields and CDP identities", async () => {
  for (const secret of ["name", "value", "nodeId", "root", "page-1", "textbox"]) {
    const base = fixture();
    const connection = {async send(method, params) {
      const reply = await base.send(method, params);
      if (method === "Accessibility.getFullAXTree") {
        reply.nodes[0].name.value = `Account ${secret}`;
        reply.nodes[0].value = {value: secret};
      }
      return reply;
    }};
    const snapshot = await captureBrowserSnapshot({connection, sessionId: "page", targetId: "target",
      documentId: "page-1", browserGeneration: 1, snapshotRevision: 1, protectedValues: [secret]});
    assert.equal(snapshot.document_id, "page-1");
    assert.equal(snapshot.accessibility_nodes[0].name, "Account [redacted]", secret);
    assert.equal(snapshot.accessibility_nodes[0].value, "[redacted]", secret);
    assert.equal(snapshot.accessibility_nodes[0].role, "textbox", secret);
    assert.equal(snapshot.accessibility_nodes[0].node_ref, "backend:100", secret);
  }
});

// Element names can be page-owned custom tags, unlike transport keys and AX enums.
test("MP-08/MP-11 a captured value echoed in a custom tag remains protected", async () => {
  const secret = "PRIVATE-SECRET-ELEMENT";
  const connection = { async send(method) {
    if (method === "Page.getFrameTree") return {frameTree:{frame:{id:"root",loaderId:"page-1"}}};
    if (method === "Accessibility.getFullAXTree") return {nodes:[]};
    return {strings:[secret],documents:[{nodes:{backendNodeId:[1],nodeType:[1],nodeName:[0],nodeValue:[-1],parentIndex:[-1],attributes:[[]]}}]};
  }};
  const snapshot = await captureBrowserSnapshot({connection,sessionId:"page",targetId:"target",documentId:"page-1",browserGeneration:1,snapshotRevision:1,protectedValues:[secret]});
  assert.equal(snapshot.dom_nodes[0].node_name,"[redacted]");
  assert.equal(observations.redactSnapshot({...snapshot,dom_nodes:[{...snapshot.dom_nodes[0],node_name:secret}]},[secret]).dom_nodes[0].node_name,"[redacted]");
});

test("MP-08/MP-11 observed controls after decorative nodes fit in the DOM budget", async () => {
  const connection = {async send(method) {
    if (method === "Page.getFrameTree") return {frameTree:{frame:{id:"root",loaderId:"page-1"}}};
    if (method === "Accessibility.getFullAXTree") return {nodes:[{nodeId:"field",backendDOMNodeId:7,role:{value:"textbox"},name:{value:"Code"},properties:[{name:"focused",value:{value:true}}]}]};
    return {strings:["DIV","INPUT","type","text"],documents:[{nodes:{backendNodeId:[1,2,3,4,5,6,7],nodeType:[1,1,1,1,1,1,1],nodeName:[0,0,0,0,0,0,1],nodeValue:[-1,-1,-1,-1,-1,-1,-1],parentIndex:[-1,0,1,2,3,4,5],attributes:[[],[],[],[],[],[],[2,3]]}}]};
  }};
  const snapshot=await capture(connection,{maxNodes:3});
  assert.equal(snapshot.dom_nodes.length,3);
  assert(snapshot.dom_nodes.some(n=>n.node_ref==="backend:7"&&n.node_name==="INPUT"));
  assert.equal(snapshot.accessibility_nodes[0].focused,true);
  const refs=new Set(snapshot.dom_nodes.map(n=>n.node_ref));
  assert(snapshot.dom_nodes.every(n=>n.parent_ref===null||refs.has(n.parent_ref)));
  assert.equal(snapshot.dom_nodes.at(-1).parent_ref,"backend:2");
});

// MP-08 / MP-09 / MP-10 / MP-11 review P2: fixed dialog/download metadata is not page text.
test('MP-11 browser inventory scrubs page fields while preserving protocol metadata', () => {
  const state = {
    state: 'ready', generation: 7, active_tab_id: 'same-value',
    tabs: [{tab_id:'same-value',document_id:'same-value',title:'same-value',url:'https://example.com/same-value'}],
    dialogs: [{dialog_id:'same-value',document_id:'same-value',kind:'prompt',message:'same-value',default_prompt:'same-value',origin:'https://same-value.test'}, {dialog_id:'permission',kind:'permission',message:'geolocation',origin:'https://same-value.test'}],
    downloads: [{download_id:'same-value',tab_id:'same-value',state:'done',name:'same-value',path:'/work/same-value'}],
  };
  const clean = observations.redactBrowserState(state, ['same-value', 'ready', 'prompt', 'done', 'generation', 'geolocation']);
  assert.equal(clean.state, 'ready'); assert.equal(clean.generation, 7);
  assert.equal(clean.active_tab_id, 'same-value');
  assert.equal(clean.tabs[0].tab_id, 'same-value'); assert.equal(clean.tabs[0].document_id, 'same-value');
  assert.equal(clean.tabs[0].title, '[redacted]'); assert.equal(clean.tabs[0].url, 'https://example.com/[redacted]');
  assert.equal(clean.dialogs[0].dialog_id, 'same-value'); assert.equal(clean.dialogs[0].kind, 'prompt');
  assert.equal(clean.dialogs[0].message, '[redacted]'); assert.equal(clean.dialogs[0].default_prompt, '[redacted]');
  assert.equal(clean.dialogs[0].origin, 'https://[redacted].test');
  assert.equal(clean.dialogs[1].message, 'geolocation');
  assert.equal(clean.dialogs[1].origin, 'https://[redacted].test');
  assert.equal(clean.downloads[0].download_id, 'same-value'); assert.equal(clean.downloads[0].state, 'done');
  assert.equal(clean.downloads[0].name, '[redacted]'); assert.equal(clean.downloads[0].path, '/work/[redacted]');
});

test("row 559/553: each DOM document reports its scroll offset so a bound converts to a click point", async () => {
  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "root", loaderId: "page-1" } } };
      if (method === "DOMSnapshot.captureSnapshot") return {
        strings: ["DIV", "#document"],
        documents: [{ documentURL: -1, scrollOffsetX: 12, scrollOffsetY: 500,
          nodes: { backendNodeId: [5], nodeType: [1], nodeName: [0], parentIndex: [-1], attributes: [[]] },
          layout: { nodeIndex: [0], bounds: [[100, 800, 600, 48]] } }],
      };
      return { nodes: [] };
    },
  };
  const snapshot = await captureBrowserSnapshot({ connection, sessionId: "page", targetId: "target", documentId: "page-1",
    browserGeneration: 1, snapshotRevision: 1 });
  assert.deepEqual(snapshot.dom_documents[0].scroll, { x: 12, y: 500 });
  assert.deepEqual(snapshot.dom_nodes[0].bounds, { x: 100, y: 800, width: 600, height: 48 });
});

test("Row 2488: snapshot normalizes physical HiDPI DOMSnapshot bounds and scroll to CSS pixels", async () => {
  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "root", loaderId: "page-1" } } };
      if (method === "Page.getLayoutMetrics") return {
        layoutViewport: { clientWidth: 2560, clientHeight: 1600 },
        cssLayoutViewport: { clientWidth: 1280, clientHeight: 800 },
      };
      if (method === "DOMSnapshot.captureSnapshot") return {
        strings: ["BUTTON", "#document"],
        documents: [{ documentURL: -1, scrollOffsetX: 24, scrollOffsetY: 200,
          nodes: { backendNodeId: [92], nodeType: [1], nodeName: [0], parentIndex: [-1], attributes: [[]] },
          layout: { nodeIndex: [0], bounds: [[138, 410, 88, 64]] } }],
      };
      return { nodes: [] };
    },
  };
  const snapshot = await captureBrowserSnapshot({ connection, sessionId: "page", targetId: "target", documentId: "page-1",
    browserGeneration: 1, snapshotRevision: 1 });
  assert.deepEqual(snapshot.dom_documents[0].scroll, { x: 12, y: 100 });
  assert.deepEqual(snapshot.dom_nodes[0].bounds, { x: 69, y: 205, width: 44, height: 32 });
});
