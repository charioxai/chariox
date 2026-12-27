import assert from 'node:assert/strict';
import test from 'node:test';
import { PassThrough } from 'node:stream';
import { connectCdpPipe } from './kernel-browser-cdp-pipe.mjs';
function pipe() {
 const input = new PassThrough(), output = new PassThrough();
 const connection = connectCdpPipe(input, output, 50);
 return { input, output, connection };
}
test('private CDP preserves sessions, fragmented replies and events', async () => {
 const {input,output,connection}=pipe();
 const events=[];connection.subscribe(event=>events.push(event));
 const pending=connection.send('Runtime.evaluate',{expression:'1'},'session');
 await Promise.resolve();
 const wire=JSON.parse(input.read().toString().slice(0,-1));
 assert.equal(wire.sessionId,'session');
 const reply=Buffer.from(JSON.stringify({id:wire.id,result:{value:'🙂'}})+'\0'+JSON.stringify({method:'Page.loadEventFired',sessionId:'session'})+'\0');
 for (const byte of reply) output.write(Buffer.from([byte]));
 assert.deepEqual(await pending,{value:'🙂'});
 assert.equal(events[0].method,'Page.loadEventFired');
 await connection.close();assert.equal(input.destroyed,true);assert.equal(output.destroyed,true);
});
for (const failure of ['end','invalid','oversized']) test(`private CDP fails closed on ${failure}`, async () => {
 const {output,connection}=pipe();
 const pending=connection.send('Browser.getVersion');
 const rejected=assert.rejects(pending);
 if(failure==='end') output.end();
 if(failure==='invalid') output.write('{bad}\0');
 if(failure==='oversized') output.write(Buffer.alloc(16*1024*1024+1,65));
 await rejected;assert.equal(connection.isOpen(),false);
 await connection.close();
});
test('private CDP bounds queued writes', async () => {
 const {input,connection}=pipe();
 input.write(Buffer.alloc(16*1024*1024,65));
 await assert.rejects(connection.send('Browser.getVersion'));
 assert.equal(connection.isOpen(),false);
 await connection.close();
});

// MP-08/MP-10/MP-11: never merge observations or their binding, only pipe writes.
test('MP-08/MP-10 concurrent native fences share a bounded ordered CDP write',async()=>{
 const {input,output,connection}=pipe();let writes=0;
 const write=input.write.bind(input);input.write=(...args)=>{writes++;return write(...args)};
 const frame=connection.send('Page.getFrameTree',{},'s'),visibility=connection.send('Runtime.evaluate',{expression:'document.visibilityState'},'s');
 try{
  await Promise.resolve();assert.equal(writes,1);
  const commands=input.read().toString().split('\0').filter(Boolean).map(JSON.parse);
  assert.deepEqual(commands.map(c=>c.method),['Page.getFrameTree','Runtime.evaluate']);
  for(const [i,c] of commands.entries())output.write(JSON.stringify({id:c.id,result:{binding:i}})+'\0');
  assert.deepEqual(await frame,{binding:0});assert.deepEqual(await visibility,{binding:1});
 }finally{await connection.close();await Promise.allSettled([frame,visibility])}
});
test('MP-11 closing a private CDP pipe retires queued commands before flushing',async()=>{
 const {input,connection}=pipe();let writes=0;input.write=()=>{writes++;return true};
 const pending=connection.send('Page.getFrameTree',{},'s');const rejected=assert.rejects(pending);
 await connection.close();await rejected;await Promise.resolve();assert.equal(writes,0);
});
test('MP-11 a synchronous batched CDP write failure rejects every fence',async()=>{
 const {input,output,connection}=pipe();
 input.write=()=>{throw Error('MP-11: injected private pipe failure')};
 const frame=connection.send('Page.getFrameTree',{},'s'),visibility=connection.send('Runtime.evaluate',{},'s');
 const rejected=Promise.all([assert.rejects(frame),assert.rejects(visibility)]);
 await rejected;assert.equal(connection.isOpen(),false);
 assert.equal(input.destroyed,true);assert.equal(output.destroyed,true);
});

// MP-08/MP-10 (real site html.spec.whatwg.org): one page's reply above the frame bound failed the whole
// private pipe, which retired the person's entire browser (every Tab). Only that request fails now;
// an oversized event or unframed data still fails closed (above).
test('MP-08/MP-10 an oversized CDP reply fails only its own request', async () => {
 const {input,output,connection}=pipe();
 const big=connection.send('Runtime.evaluate',{expression:'huge'},'s');const rejected=assert.rejects(big,/exceeds/);
 await Promise.resolve();const wire=JSON.parse(input.read().toString().slice(0,-1));
 const head=Buffer.from(`{"id":${wire.id},"result":{"result":{"type":"string","value":"`);
 output.write(head);for(let n=0;n<17;n++)output.write(Buffer.alloc(1024*1024,65));output.write(Buffer.from('"}},"sessionId":"s"}\0'));
 await rejected;assert.equal(connection.isOpen(),true);
 const next=connection.send('Browser.getVersion');await Promise.resolve();
 const again=JSON.parse(input.read().toString().slice(0,-1));output.write(JSON.stringify({id:again.id,result:{product:'Chrome'}})+'\0');
 assert.deepEqual(await next,{product:'Chrome'});
 await connection.close();
});

test('MP-08/MP-10 an oversized flat-session CDP reply with sessionId before id fails only its own request', async () => {
 const { input, output, connection } = pipe();
 const longSession = '0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF';
 const big = connection.send('DOMSnapshot.captureSnapshot', { computedStyles: [] }, longSession);
 const rejected = assert.rejects(big, /exceeds/);
 await Promise.resolve();
 const wire = JSON.parse(input.read().toString().slice(0, -1));
 const head = Buffer.from(`{"sessionId":"${longSession}","id":${wire.id},"result":{"strings":["`);
 output.write(head);
 for (let n = 0; n < 17; n++) output.write(Buffer.alloc(1024 * 1024, 65));
 output.write(Buffer.from('"]}}\0'));
 await rejected;
 assert.equal(connection.isOpen(), true, 'oversized flat-session reply must not kill the whole CDP pipe');
 const next = connection.send('Browser.getVersion');
 await Promise.resolve();
 const again = JSON.parse(input.read().toString().slice(0, -1));
 output.write(JSON.stringify({ id: again.id, result: { product: 'Chrome' } }) + '\0');
 assert.deepEqual(await next, { product: 'Chrome' });
 await connection.close();
});

// MP-08/MP-10/MP-11: an App handler owns its request until reply or connection loss.
test('private CDP can wait for a handler beyond the default round trip', async () => {
 const {input,output,connection}=pipe();
 const pending=connection.send('Runtime.evaluate',{},'s',{timeoutMs:null});
 try {
  const observed=pending.then(result=>({result}),error=>({error}));
  await new Promise(resolve=>setTimeout(resolve,80));
  const wire=JSON.parse(input.read().toString().slice(0,-1));
  output.write(JSON.stringify({id:wire.id,result:{done:true}})+'\0');
  assert.deepEqual(await observed,{result:{done:true}});
 } finally { await connection.close(); }
});

test('Row 954: private CDP records distinct close reasons on EOF, oversized event and backpressure', async () => {
 for (const [kind, expected] of [
  ['eof', 'cdp_pipe_eof'],
  ['oversized', 'cdp_pipe_oversized_event'],
  ['backpressure', 'cdp_pipe_backpressure'],
 ]) {
  const { input, output, connection } = pipe();
  const events = [];
  connection.subscribe(ev => events.push(ev));
  if (kind === 'eof') output.end();
  if (kind === 'oversized') output.write(Buffer.alloc(16 * 1024 * 1024 + 1, 65));
  if (kind === 'backpressure') {
   input.write(Buffer.alloc(16 * 1024 * 1024, 65));
   await assert.rejects(connection.send('Browser.getVersion'));
  }
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.equal(connection.closeReason, expected, kind);
  const disc = events.find(ev => ev.method === 'Chariox.browserDisconnected');
  assert.equal(disc?.params?.reason, expected, kind);
  await connection.close();
 }
});

test('Row 2660: connection.flush writes pending CDP commands synchronously before microtask flush', async () => {
 const { input, connection } = pipe();
 try {
  const pending = connection.send('Runtime.evaluate', { expression: '0', userGesture: true }, 's');
  pending.catch(() => {});
  assert.equal(input.read(), null, 'ordinary send waits for microtask batching');
  connection.flush();
  const wire = input.read();
  assert.ok(wire && wire.toString().includes('"userGesture":true'), 'flush writes immediately to pipe');
 } finally { await connection.close(); }
});
