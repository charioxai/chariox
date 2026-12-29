// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-09/MP-10/MP-11: real sandboxed Chrome through the production host request path.
import test from 'node:test';
import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {mkdir,readFile,access,rm} from 'node:fs/promises';
import path from 'node:path';
import {KernelBrowserHost} from './kernel-browser-host.mjs';
const root=process.env.CHARIOX_BRDL_DRILL_ROOT;
assert(root,'explicit disposable drill root required');
const wait=ms=>new Promise(resolve=>setTimeout(resolve,ms));
async function until(read,label){for(let i=0;i<200;i++){const value=await read();if(value)return value;await wait(50)}throw Error(`timed out: ${label}`)}

async function withDownloadPage(run) {
  const appStorageRoot=path.join(root,'app-storage');
  await mkdir(appStorageRoot,{recursive:true,mode:0o700});
  const host=new KernelBrowserHost(path.join(root,'browser'),{appStorageRoot});
  const server=createServer((request,response)=>{
    // Keep the first navigation uncommitted until Chrome replaces it with the attachment.
    if(request.url==='/pending')return;
    if(request.url==='/')return response.end('<!doctype html><a style="display:block;width:300px;height:80px" href="/slow">Download slowly</a>');
    response.writeHead(200,{'Content-Disposition':'attachment; filename="report.bin"','Content-Length':request.url==='/oversize'?300*1024*1024:4*1024*1024,'Content-Type':'application/octet-stream'});
    const interval=setInterval(()=>{if(response.destroyed){clearInterval(interval);return}response.write(Buffer.alloc(65536,65));if(response.bytesSent>=4*1024*1024){clearInterval(interval);response.end()}},40);
    let bytes=0;response.bytesSent=0;const write=response.write.bind(response);response.write=chunk=>{bytes+=chunk.length;response.bytesSent=bytes;return write(chunk)};
    response.on('close',()=>clearInterval(interval));
  });
  try{
    await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve)); const url=`http://127.0.0.1:${server.address().port}`;
    const initial=await host.request({op:'start'});assert.deepEqual(initial.downloads,[]);
    await run(host,url);
  }finally{await host.stop();server.closeAllConnections();await new Promise(resolve=>server.close(resolve));await rm(root,{recursive:true,force:true})}
}

function waitForLink(host, {tab_id, generation}) {
  return until(async () => {
    const {snapshot} = await host.request({op:'snapshot', tab_id, generation});
    return snapshot.dom_nodes.some(node => node.node_name === 'A' && node.attributes?.href === '/slow');
  }, 'download link in the page');
}

test('MP-08/MP-09/MP-10/MP-11 attachment navigation, link click, progress, readable path and cancellation', {timeout:60000},()=>withDownloadPage(async(host,url)=>{
    const opened=await host.request({op:'open',url:`${url}/`,_download_session:'room-a'});let tab=opened.tabs.find(tab=>tab.tab_id===opened.tab_id);
    await waitForLink(host, opened);
    const completed=host.handle({id:2,method:'host.downloads.wait',params:{session_id:'room-a',after:'',wait_ms:10000}});
    const navigate=await host.request({op:'navigate',tab_id:tab.tab_id,generation:opened.generation,url:`${url}/attachment`,_download_session:'room-a'});
    assert.ok(Array.isArray(navigate.downloads),'attachment navigation succeeds and retains download state');
    await until(async()=>{const state=await host.request({op:'state'});return state.downloads.find(d=>d.state==='in_progress'&&d.bytes>0)},'observable progress');
    const done=await until(async()=>{const state=await host.request({op:'state'});return state.downloads.find(d=>d.state==='done')},'readable completed file');
    assert.equal((await readFile(done.path)).length,4*1024*1024);
    assert.deepEqual((await completed).result, {
      revision: done.download_id,
      downloads: [{download_id:done.download_id,name:'report.bin',path:done.path}],
    });
    assert.equal(path.basename(done.path), 'report.bin');
    const elsewhere=await host.handle({id:3,method:'host.downloads.wait',params:{session_id:'room-b',after:'',wait_ms:0}});
    assert.deepEqual(elsewhere.result.downloads,[]);
    tab=(await host.request({op:'state'})).tabs.find(t=>t.tab_id===tab.tab_id);
    await host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'click',x:60,y:40},_download_session:'room-a'});
    const active=await until(async()=>{const state=await host.request({op:'state'});return state.downloads.find(d=>d.download_id!==done.download_id&&d.state==='in_progress'&&d.bytes>0)},'click download');
    await host.request({op:'cancel_download',tab_id:tab.tab_id,generation:opened.generation,download_id:active.download_id});
    const cancelled=await until(async()=>{const state=await host.request({op:'state'});return state.downloads.find(d=>d.download_id===active.download_id&&d.state==='cancelled')},'cancelled download');
    assert.equal(cancelled.path,null);
    await host.request({op:'navigate',tab_id:tab.tab_id,generation:opened.generation,url:`${url}/oversize`,_download_session:'room-a'});
    const capped=await until(async()=>{const state=await host.request({op:'state'});return state.downloads.find(d=>d.state==='failed'&&d.reason==='file_size_limit')},'oversize stream cancelled');
    assert.equal(capped.path,null);assert.ok(capped.bytes<1024*1024,'Content-Length is bounded before receiving the large body');
    const second=await host.request({op:'open',url:`${url}/`,_download_session:'room-b'});
    await waitForLink(host, second);
    await host.request({op:'navigate',tab_id:second.tab_id,generation:second.generation,url:`${url}/other`,_download_session:'room-b'});
    const two=await until(async()=>{const state=await host.request({op:'state'});return state.downloads.some(d=>d.tab_id===second.tab_id)?state:null},'second tab download');
    assert.equal(new Set(two.downloads.map(d=>d.tab_id)).size,2);
    await host.handle({id:1,method:'host.downloads.cleanup',params:{session_id:'room-a'}});
    await assert.rejects(access(done.path));assert.equal(host.downloads.state().some(d=>d.tab_id===tab.tab_id),false);
    console.log(JSON.stringify({result:'PASS',attachment:done,link:cancelled,size_cap:capped,two_tabs:true,cleanup:true}));
}));

test('a file address entered before the first page commits supports progress, completion and Cancel', {timeout:60000}, () => withDownloadPage(async (host, url) => {
  for (const cancel of [false, true]) {
    const opened = await host.request({op:'open',url:url+'/pending',_download_session:'room-a'});
    const binding = {tab_id:opened.tab_id, generation:opened.generation};
    await host.request({op:'navigate',...binding,url:url+'/attachment',_download_session:'room-a'});
    const download = async () => (await host.request({op:'state'})).downloads.find(d => d.tab_id === binding.tab_id);
    const active = await until(async () => {
      const current = await download();
      return current?.state === 'in_progress' && current.bytes > 0 && current;
    }, 'observable progress before first commit');
    if (cancel) await host.request({op:'cancel_download',...binding,download_id:active.download_id});
    const result = await until(async () => {
      const current = await download();
      return current?.download_id === active.download_id && current.state === (cancel ? 'cancelled' : 'done') && current;
    }, cancel ? 'cancelled download' : 'completed download');
    if (cancel) assert.equal(result.path, null);
    else assert.equal((await readFile(result.path)).length, 4*1024*1024);
  }
}));
