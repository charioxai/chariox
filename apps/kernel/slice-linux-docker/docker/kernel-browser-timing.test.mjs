// MP-08/MP-10/MP-11: bounded timing records must survive batching/shutdown.
import test from 'node:test';import assert from 'node:assert/strict';
import {mkdtempSync,readFileSync,existsSync,rmSync,statSync,writeFileSync} from 'node:fs';import {tmpdir} from 'node:os';import path from 'node:path';
import {displayTiming,slowMark,roomDisplayTiming,stallWatch,timedHostRequests} from './kernel-browser-timing.mjs';
test('MP-08/MP-10 native diagnostics batch without losing order or final shutdown records',()=>{
 const root=mkdtempSync(path.join(tmpdir(),'chariox-mp24-timing-')),old=process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
 const timing=displayTiming(root),file=path.join(root,'display-timing.jsonl');
 try{
  delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;timing('disabled',0,1);assert(!existsSync(file));
  process.env.CHARIOX_BROWSER_DISPLAY_TIMING='1';timing('capture',1,2);timing.batch([['convert',2,3],['encode',3,5]]);assert(!existsSync(file));
  for(let i=0;i<600;i++)timing('control',i,i+1);
  assert(existsSync(file),'bounded accumulation flushes before growing');timing.flush();
  const records=readFileSync(file,'utf8').trim().split('\n').map(JSON.parse);
  assert.equal(records.length,603);assert.deepEqual(records.slice(0,3).map(r=>[r.stage,r.duration_ms]),[['capture',1],['convert',1],['encode',2]]);
  assert.deepEqual(records.slice(3).map(r=>r.started_ms),Array.from({length:600},(_,i)=>i));
 }finally{timing.flush();if(old===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;else process.env.CHARIOX_BROWSER_DISPLAY_TIMING=old;rmSync(root,{recursive:true,force:true})}
});
test('MP-08/MP-10/MP-11 a diagnostic written before the browser root exists never ends the controller',()=>{
 const parent=mkdtempSync(path.join(tmpdir(),'chariox-vn4-timing-')),old=process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
 const root=path.join(parent,'state','kernel-browser','profile-root'),file=path.join(root,'display-timing.jsonl');
 const timing=displayTiming(root),blocked=displayTiming(path.join(parent,'blocker','below'));
 try{
  process.env.CHARIOX_BROWSER_DISPLAY_TIMING='1';
  timing('early',1,2);timing.flush();
  assert.deepEqual(readFileSync(file,'utf8').trim().split('\n').map(line=>JSON.parse(line).stage),['early'],'the first record lands in a root that did not exist yet');
  assert.equal(statSync(root).mode&0o777,0o700,'the root it creates is private like the browser root');
  writeFileSync(path.join(parent,'blocker'),'a file where a directory is needed');
  const logged=[],log=console.error;console.error=(...line)=>logged.push(line.join(' '));
  try{blocked('lost',1,2);blocked.hardware('lost');assert.doesNotThrow(()=>blocked.flush(),'a diagnostic that cannot be written is dropped, not thrown into a timer');blocked('lost',3,4);blocked.flush()}
  finally{console.error=log}
  assert.deepEqual(logged,['CHARIOX-LOG display_timing_unwritable'],'the first dropped record is named once for the daemon log');
 }finally{timing.flush();if(old===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;else process.env.CHARIOX_BROWSER_DISPLAY_TIMING=old;rmSync(parent,{recursive:true,force:true})}
});
test('MP-08/MP-10 input/frame join records keep finite numbers only',()=>{
 const root=mkdtempSync(path.join(tmpdir(),'chariox-mp24-timing-')),old=process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
 const timing=displayTiming(root),file=path.join(root,'display-timing.jsonl');
 try{
  delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;timing.event('frame_out',{at:1,sequence:1});timing.flush();assert(!existsSync(file));
  process.env.CHARIOX_BROWSER_DISPLAY_TIMING='1';
  timing.event('frame_out',{at:5,sequence:7,kind:1,published_ms:6,encoded_ms:undefined,text:'page data'});timing.flush();
  const [record]=readFileSync(file,'utf8').trim().split('\n').map(JSON.parse);
  assert.equal(record.stage,'frame_out');assert.equal(record.started_ms,5);assert.equal(record.sequence,7);assert.equal(record.published_ms,6);
  assert(!('text' in record)&&!('encoded_ms' in record)&&!('at' in record));
 }finally{timing.flush();if(old===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;else process.env.CHARIOX_BROWSER_DISPLAY_TIMING=old;rmSync(root,{recursive:true,force:true})}
});

test('MP-08/MP-10/MP-11 scheduler attribution records only input waiting time',()=>{
 const events=[],handled=[],host={timing:(...args)=>events.push(args),handle:(...args)=>(handled.push(args),'result')};
 const adapter=timedHostRequests(host,()=>({kind:'barrier'}));
 const input={method:'host.browser',params:{op:'input',input:{kind:'text',text:'must never be logged'},document_id:'private-binding'}};
 const native={method:'host.computer',params:{op:'input',input:{kind:'text',text:'must never be logged'},surface_id:'private-binding'}};
 const read={method:'host.browser',params:{op:'state'}};
 assert.deepEqual(adapter.scheduleRequest(input),{kind:'barrier'});adapter.scheduleRequest(read);adapter.scheduleRequest(native);
 assert.equal(adapter.handleRequest(input,{signal:null}),'result');adapter.handleRequest(read,{});adapter.handleRequest(native,{});
 assert.equal(events.length,2);for(const event of events){assert.equal(event.length,2);assert.equal(event[0],'host_input_queue');assert(Number.isFinite(event[1]));}assert.equal(events[0].length,2);assert.equal(events[0][0],'host_input_queue');assert(Number.isFinite(events[0][1]));
 assert.equal(handled[0][0],input);assert.equal(handled[1][0],read);
});

test('MP-08/MP-10/MP-11 region target attribution spans completion without exposing the request',async()=>{
 const events=[],gate=Promise.withResolvers();
 const query={method:'host.browser',params:{op:'display_input_target',binding_id:'private-binding',input:{text:'private-input'}}};
 const host={timing:(...args)=>events.push(args),handle:()=>gate.promise};
 const adapter=timedHostRequests(host,()=>({kind:'barrier'}));
 adapter.scheduleRequest(query);const result=adapter.handleRequest(query,{});
 assert.deepEqual(events.map(e=>e[0]),['host_input_target_queue']);
 gate.resolve('target');assert.equal(await result,'target');
 assert.deepEqual(events.map(e=>e[0]),['host_input_target_queue','host_input_target']);
 for(const e of events){assert.equal(e.length,2);assert(Number.isFinite(e[1]))}
 assert(!JSON.stringify(events).includes('private-'));
});

test('MP-08/MP-10/MP-11 target attribution preserves sync results and failures',async()=>{
 const query={method:'host.browser',params:{op:'display_input_target'}},events=[];
 const failure=Error('private-failure');
 const adapter=handle=>timedHostRequests({timing:(...args)=>events.push(args),handle},()=>null);
 assert.equal(adapter(()=>7).handleRequest(query,{}),7);
 assert.throws(()=>adapter(()=>{throw failure}).handleRequest(query,{}),error=>error===failure);
 await assert.rejects(adapter(()=>Promise.reject(failure)).handleRequest(query,{}),error=>error===failure);
 assert.equal(events.length,3);for(const e of events){assert.equal(e[0],'host_input_target');assert.equal(e.length,2);assert(Number.isFinite(e[1]))}
 assert(!JSON.stringify(events).includes('private-'));
});

test('MP-08/MP-10/MP-11 display attribution exposes only a fixed numeric source kind',async()=>{
 const events=[],gate=Promise.withResolvers(),timing=(...args)=>events.push(args);
 timing.event=(stage,fields)=>events.push([stage,fields]);
 const query={method:'host.browser',params:{op:'screenshot',display_subscription_id:'private-binding'}};
 const host={timing,displays:new Map([['private-binding',{regionTarget:{kind:'region'}}]]),handle:()=>gate.promise};
 const adapter=timedHostRequests(host,()=>({kind:'bridge'}));
 adapter.scheduleRequest(query);const result=adapter.handleRequest(query,{});
 assert.equal(events[0][0],'host_display_queue');gate.resolve('frame');assert.equal(await result,'frame');
 assert.equal(events[1][0],'host_display');assert.equal(events[1][1].source_kind,2);assert(Number.isFinite(events[1][1].at));
 assert(!JSON.stringify(events).includes('private-'));
});

test('MP-08/MP-10 a stage over a quarter second is named in the timing log, a quick one is not',async()=>{
 const marks=[];
 assert.equal(await slowMark((stage)=>marks.push(stage),'input_wait quick',Promise.resolve(7)),7);
 await assert.rejects(slowMark((stage)=>marks.push(stage),'input_wait slow',new Promise((_,reject)=>setTimeout(()=>reject(new Error('late')),300))),/late/);
 assert.deepEqual(marks,['input_wait slow']);
});

test('MP-08/MP-10/MP-11 Room worker trace uses the kernel-owned packet root after environment scrubbing',()=>{
 const root=mkdtempSync(path.join(tmpdir(),'chariox-room-timing-')),old=process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
 try{
  process.env.CHARIOX_BROWSER_DISPLAY_TIMING='1';
  const timing=roomDisplayTiming({CHARIOX_BROWSER_DISPLAY_PACKET_ROOT:root});
  timing.event('room_display_queue',{at:1,viewer:2,delivery:1});timing.flush();
  const [row]=readFileSync(path.join(root,'display-timing.jsonl'),'utf8').trim().split('\n').map(JSON.parse);
  assert.equal(row.viewer,2);assert.equal(row.delivery,1);
  const disabled=roomDisplayTiming({});assert.doesNotThrow(()=>disabled('room_display_queue',1));
 }finally{if(old===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;else process.env.CHARIOX_BROWSER_DISPLAY_TIMING=old;rmSync(root,{recursive:true,force:true})}
});

test('row-1362 display-timing.jsonl rotates within cap across restarts and trims oversized pre-existing files',()=>{
 const root=mkdtempSync(path.join(tmpdir(),'chariox-r1362-timing-')),old=process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
 const file=path.join(root,'display-timing.jsonl'),backup=path.join(root,'display-timing.jsonl.1');
 const totalBytes=()=> (existsSync(file)?statSync(file).size:0)+(existsSync(backup)?statSync(backup).size:0);
 try{
  process.env.CHARIOX_BROWSER_DISPLAY_TIMING='1';
  const cap=4096;
  const first=displayTiming(root,{maxBytes:cap});
  for(let i=0;i<90;i++){first('stage_a',i,i+1);first.flush();}
  assert(totalBytes()<=cap,`in-run total ${totalBytes()} must stay <= ${cap}`);
  const second=displayTiming(root,{maxBytes:cap});
  for(let i=90;i<180;i++){second('stage_b',i,i+1);second.flush();}
  assert(totalBytes()<=cap,`post-restart total ${totalBytes()} must stay <= ${cap}`);
  const latest=readFileSync(file,'utf8').trim().split('\n').map(JSON.parse);
  assert.equal(latest.at(-1).started_ms,179,'newest record must be retained after rotation');
  // Seed an oversized pre-existing file (> default 4 MiB cap) and verify startup trims it even when disabled.
  delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
  const line=JSON.stringify({stage:'legacy',started_ms:1,ended_ms:2,duration_ms:1})+'\n';
  writeFileSync(file,line.repeat(Math.ceil((5*1024*1024)/line.length)));
  displayTiming(root);
  assert(totalBytes()<=4*1024*1024,`default startup trim must bound pre-existing 5 MiB file (got ${totalBytes()})`);
  const trimmedLines=readFileSync(file,'utf8').trim().split('\n');
  assert(trimmedLines.length>0&&JSON.parse(trimmedLines[0]).stage==='legacy','trimmed file must remain valid JSONL');
 }finally{if(old===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;else process.env.CHARIOX_BROWSER_DISPLAY_TIMING=old;rmSync(root,{recursive:true,force:true})}
});

test('row-1362 display-hardware.jsonl stays bounded and rotates across restarts',()=>{
 const root=mkdtempSync(path.join(tmpdir(),'chariox-r1362-hw-')),old=process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
 const file=path.join(root,'display-hardware.jsonl'),backup=path.join(root,'display-hardware.jsonl.1');
 const totalBytes=()=> (existsSync(file)?statSync(file).size:0)+(existsSync(backup)?statSync(backup).size:0);
 try{
  process.env.CHARIOX_BROWSER_DISPLAY_TIMING='1';
  const cap=2048;
  const first=displayTiming(root,{maxHardwareBytes:cap});
  for(let i=0;i<40;i++)first.hardware(`gpu_probe_${i}_${'x'.repeat(64)}`);
  assert(totalBytes()<=cap,`in-run hardware total ${totalBytes()} must stay <= ${cap}`);
  const second=displayTiming(root,{maxHardwareBytes:cap});
  for(let i=40;i<80;i++)second.hardware(`gpu_probe_${i}_${'x'.repeat(64)}`);
  assert(totalBytes()<=cap,`post-restart hardware total ${totalBytes()} must stay <= ${cap}`);
  const latest=readFileSync(file,'utf8').trim().split('\n').map(JSON.parse);
  assert(latest.at(-1).diagnostic.startsWith('gpu_probe_79_'),'newest hardware diagnostic must be retained');
 }finally{if(old===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;else process.env.CHARIOX_BROWSER_DISPLAY_TIMING=old;rmSync(root,{recursive:true,force:true})}
});

test('row-1449 batched timing flushes within small maxBytes caps and timing.event guards fields', () => {
  const root = mkdtempSync(path.join(tmpdir(), 'chariox-r1449-timing-')), old = process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
  const file = path.join(root, 'display-timing.jsonl'), backup = path.join(root, 'display-timing.jsonl.1');
  const totalBytes = () => (existsSync(file) ? statSync(file).size : 0) + (existsSync(backup) ? statSync(backup).size : 0);
  try {
    process.env.CHARIOX_BROWSER_DISPLAY_TIMING = '1';
    const cap = 2048;
    const timing = displayTiming(root, { maxBytes: cap });
    // Emit 60 records without manual per-record flush(): batching must flush before exceeding cap/2 instead of dropping the batch.
    for (let i = 0; i < 60; i++) timing('batched_stage', i, i + 1);
    timing.flush();
    assert(existsSync(file), 'batched records under small maxBytes cap must not be dropped');
    assert(totalBytes() <= cap, `total bytes ${totalBytes()} must stay <= ${cap}`);
    const rows = readFileSync(file, 'utf8').trim().split('\n').map(JSON.parse);
    assert.equal(rows.at(-1).started_ms, 59);

    // timing.event must never throw on missing fields and must not allow fields to overwrite stage or timing keys.
    assert.doesNotThrow(() => timing.event('empty_event'));
    assert.doesNotThrow(() => timing.batch(null));
    timing.event('protected_stage', { at: 10, stage: 999, started_ms: -1, ended_ms: -1, duration_ms: -1, seq: 42 });
    timing.flush();
    const after = readFileSync(file, 'utf8').trim().split('\n').map(JSON.parse);
    const ev = after.at(-1);
    assert.equal(ev.stage, 'protected_stage');
    assert.equal(ev.started_ms, 10);
    assert.equal(ev.seq, 42);
    assert(ev.ended_ms >= 10 && ev.duration_ms === ev.ended_ms - ev.started_ms);
  } finally {
    if (old === undefined) delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
    else process.env.CHARIOX_BROWSER_DISPLAY_TIMING = old;
    rmSync(root, { recursive: true, force: true });
  }
});

test('row 2073 the stall timer runs only while a request is open, and only when timing is on',async()=>{
 const marks=[],old=process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
 const block=ms=>{const end=performance.now()+ms;while(performance.now()<end);};
 const watch=stallWatch((stage,at)=>marks.push([stage,at]),{every:10,late:60});
 try{
  delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
  watch.begin();assert.equal(watch.active(),false,'nothing would be written');watch.end();
  process.env.CHARIOX_BROWSER_DISPLAY_TIMING='1';
  assert.equal(watch.active(),false);block(100);await new Promise(resolve=>setTimeout(resolve,30));
  assert.deepEqual(marks,[],'at rest nothing looks');
  watch.begin();watch.begin();assert.equal(watch.active(),true);
  await new Promise(resolve=>setTimeout(resolve,30));assert.deepEqual(marks,[]);
  const from=performance.timeOrigin+performance.now();block(150);await new Promise(resolve=>setTimeout(resolve,20));
  assert.equal(marks.length,1);assert.equal(marks[0][0],'node_loop_stall');assert(Math.abs(marks[0][1]-from)<30);
  watch.end();assert.equal(watch.active(),true,'the other request is still open');
  // A stall that lasts until the last request ends is still named.
  block(150);watch.end();assert.equal(watch.active(),false);assert.equal(marks.length,2);
 }finally{watch.end();watch.end();if(old===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;else process.env.CHARIOX_BROWSER_DISPLAY_TIMING=old;}
});

test('row 2073 a browser host at rest has no stall timer; a request has one until it ends',async()=>{
 const {KernelBrowserHost}=await import('./kernel-browser-host.mjs'),old=process.env.CHARIOX_BROWSER_DISPLAY_TIMING;
 const root=mkdtempSync(path.join(tmpdir(),'chariox-row2073-'));process.env.CHARIOX_BROWSER_DISPLAY_TIMING='1';
 const every=[],real=globalThis.setInterval;globalThis.setInterval=(run,ms,...rest)=>{every.push(ms);return real(run,ms,...rest);};
 try{
  const host=new KernelBrowserHost(root,{chromium:{stop:async()=>{}},browserFactory:()=>null});
  assert(!every.some(ms=>ms<1000),`timers at rest: ${every}`);
  let seen=null;host.wakeShown=async()=>{};host.handleNow=async request=>{seen=host.stalls.active();if(request.fail)throw new Error('failed');};
  await host.handle({method:'host.browser',params:{op:'observe'}});assert.equal(seen,true);assert.equal(host.stalls.active(),false);
  await assert.rejects(host.handle({method:'host.browser',params:{op:'observe'},fail:true}));assert.equal(host.stalls.active(),false);
  await host.handle({method:'host.downloads.wait',params:{}});assert.equal(seen,false,'a wait that stays open at rest counts as rest');
 }finally{globalThis.setInterval=real;if(old===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING;else process.env.CHARIOX_BROWSER_DISPLAY_TIMING=old;rmSync(root,{recursive:true,force:true});}
});
