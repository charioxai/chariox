import test from 'node:test';
import assert from 'node:assert/strict';
import {runInNewContext} from 'node:vm';
import {snapshotCardFrames, resolveCardFrame, restoreCardFrames, saveCardFrames, rememberCardFrame} from './kernel-browser-card-frame.mjs';

test('restoring a card follows only one matching iframe on its original page origin', async () => {
  const identity = {page_origin:'https://example.com',frame_origin:'https://challenge.example',id:'',name:'',title:'Challenge'};
  let origin = identity.page_origin, matches = [], released = 0;
  const connection = {async send(method, params) {
    if (method === 'Runtime.callFunctionOn') {
      const document = {baseURI:origin+'/',querySelectorAll:() => matches};
      const node = runInNewContext(`(${params.functionDeclaration})`, {location:{origin}, document, URL})(params.arguments[0].value);
      return {result:node ? {objectId:'frame'} : {subtype:'null'}};
    }
    if (method === 'DOM.describeNode') return {node:{backendNodeId:81}};
    if (method === 'Runtime.releaseObject') released++;
  }};
  const frame = (title, src) => ({id:'',name:'',title,getAttribute:() => src});
  matches = [frame('Challenge','https://challenge.example/frame#new-render-id'),frame('Other','https://unrelated.example/')];
  assert.equal(await resolveCardFrame(connection,'session',1,identity),'backend:81');
  assert.equal(released,1);
  matches.push(frame('Challenge','https://challenge.example/another'));
  assert.equal(await resolveCardFrame(connection,'session',1,identity),null,'an ambiguous frame is never chosen');
  matches.pop(); origin = 'https://another.example';
  assert.equal(await resolveCardFrame(connection,'session',1,identity),null,'a different page cannot inherit the crop');
  assert.throws(() => restoreCardFrames([['card',{tab_id:'one',frame:{}}]]),/unreadable/);
});


test('saved frame origins use the observed owner document base URI', () => {
  const snapshot = { dom_nodes: [
    {node_ref:'backend:42',document_index:0,node_name:'IFRAME',attributes:{src:'/widget',title:'Challenge'}},
    {node_ref:'frame:child:doc:backend:1',document_index:1,node_type:9},
  ], dom_documents:[{document_index:0},{document_index:1,owner_node_ref:'backend:42'}] };
  const frames = snapshotCardFrames(snapshot, 'https://example.com/page', 'https://challenge.example/base/');
  assert.equal(frames.get('frame:child:doc:backend:1').frame_origin, 'https://challenge.example');
  assert.equal(frames.get('frame:child:doc:backend:1').page_origin, 'https://example.com');
});

test('Row 1449: resolveCardFrame finds a unique matching iframe inside open Shadow DOM', async () => {
  const identity = { page_origin: 'https://example.com', frame_origin: 'https://challenge.example', id: 'chk', name: '', title: 'Widget' };
  const shadowIframe = { id: 'chk', name: '', title: 'Widget', getAttribute: () => 'https://challenge.example/embed' };
  const shadowRoot = {
    querySelectorAll: sel => sel === 'iframe' ? [shadowIframe] : [shadowIframe],
  };
  const hostEl = { shadowRoot };
  const connection = {
    async send(method, params) {
      if (method === 'Runtime.callFunctionOn') {
        const document = {
          baseURI: 'https://example.com/',
          querySelectorAll: sel => sel === 'iframe' ? [] : [hostEl],
        };
        const node = runInNewContext(`(${params.functionDeclaration})`, { location: { origin: 'https://example.com' }, document, URL })(params.arguments[0].value);
        return { result: node ? { objectId: 'shadow-frame' } : { subtype: 'null' } };
      }
      if (method === 'DOM.describeNode') return { node: { backendNodeId: 99 } };
      if (method === 'Runtime.releaseObject') return {};
    },
  };
  assert.equal(await resolveCardFrame(connection, 'session', 1, identity), 'backend:99');
});

test('Row 1449: overlapping saveCardFrames calls never regress savedCardFrameRevision', async () => {
  let releaseFirst;
  const firstGate = new Promise(r => { releaseFirst = r; });
  let saves = 0;
  const host = {
    cardFrames: new Map(),
    cardFrameRevision: 0,
    savedCardFrameRevision: 0,
    async save() {
      saves++;
      if (saves === 1) await firstGate;
    },
  };
  rememberCardFrame(host, 'c1', 'tab-1', { page_origin: 'https://a.example', frame_origin: 'https://b.example', id: '', name: '', title: 'one' });
  const p1 = saveCardFrames(host);
  rememberCardFrame(host, 'c2', 'tab-1', { page_origin: 'https://a.example', frame_origin: 'https://b.example', id: '', name: '', title: 'two' });
  await saveCardFrames(host);
  assert.equal(host.savedCardFrameRevision, 2);
  releaseFirst();
  await p1;
  assert.equal(host.savedCardFrameRevision, 2, 'slower save for revision 1 must not regress savedCardFrameRevision from 2 to 1');
});
