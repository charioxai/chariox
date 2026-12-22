// MP-08/MP-10/MP-11: Unicode has mapping-settle and physical-delivery costs.
import assert from 'node:assert/strict';
import test from 'node:test';
import {hostFailureMessage} from './kernel-browser-error-label.mjs';
import {NativeKeyboardChannel,nativeKeyboardStartupFailure} from './native-keyboard-channel.mjs';

for(const [name,text,expected] of [['ASCII','x'.repeat(128),7120],['Unicode','漢字🧪'.repeat(42)+'漢字',12240]]) {
  test(`MP-08/MP-10/MP-11 ${name} warm text retains a bounded deadline covering all 128 characters`,async t=>{
    const channel=new NativeKeyboardChannel({});
    channel.start=async()=>{};
    channel.child={stdin:{write(line){
      const {id}=JSON.parse(line);
      queueMicrotask(()=>{const call=channel.pending.get(id);channel.pending.delete(id);call.resolve({applied:true});});
    }}};
    const original=globalThis.setTimeout,delays=[];
    t.mock.method(globalThis,'setTimeout',(callback,delay,...args)=>{delays.push(delay);return original(callback,delay,...args);});
    assert.deepEqual(await channel.send({op:'input',input:{kind:'text',text}}),{applied:true});
    assert.deepEqual(delays,[expected]);
    assert(expected<20000,'physical execution stays within the native RPC bound');
  });
}

// MP-08/MP-10/MP-11 real fresh-host Pillow absence must survive the public boundary.
test('MP-08/MP-10/MP-11 keyboard startup names fixed missing dependencies without exposing stderr',()=>{
 const e=nativeKeyboardStartupFailure("Traceback private-canary /private/profile\nModuleNotFoundError: No module named 'PIL'\n");
 assert.equal(e.code,'NATIVE_DEPENDENCY_MISSING');
 assert.match(hostFailureMessage(e),/native_keyboard_pillow_missing/);
 assert(!hostFailureMessage(e).includes('private-canary'));
 const other=nativeKeyboardStartupFailure("ModuleNotFoundError: No module named 'private-canary'\n");
 assert.match(hostFailureMessage(other),/native_keyboard_unavailable/);
 assert(!hostFailureMessage(other).includes('private-canary'));
 assert.match(hostFailureMessage(new Error('MP-08: physical key readiness timeout')),/native_keyboard_readiness_timeout/);
});

test('Row 1449: NativeKeyboardChannel rejects pre-aborted send without starting, guards missing child, and single-flights concurrent start()', async () => {
  // Case 1: pre-aborted signal rejects cancelled without calling start().
  const preAbortedChannel = new NativeKeyboardChannel({});
  let startCalls = 0;
  preAbortedChannel.start = async () => { startCalls++; };
  const ac = new AbortController();
  ac.abort();
  await assert.rejects(
    preAbortedChannel.send({ op: 'input', input: { kind: 'key', key: 'a' } }, ac.signal),
    { code: 'browser_action_cancelled' },
  );
  assert.equal(startCalls, 0, 'pre-aborted send must not spawn keyboard helper');

  // Case 2: if child becomes null before send writes, reject cleanly with zero leaked pending entries.
  const closedChannel = new NativeKeyboardChannel({});
  closedChannel.start = async () => { closedChannel.child = null; };
  await assert.rejects(
    closedChannel.send({ op: 'input', input: { kind: 'key', key: 'a' } }),
    /physical key channel closed/,
  );
  assert.equal(closedChannel.pending.size, 0, 'closed send must not leak pending map entry');

  // Case 3: concurrent start() calls wait for readiness together instead of returning while ready is pending.
  const { EventEmitter } = await import('node:events');
  const { PassThrough } = await import('node:stream');
  const channel = new NativeKeyboardChannel({});
  let spawns = 0;
  let fakeStdout;
  channel.spawnChild = () => {
    spawns++;
    const child = new EventEmitter();
    child.pid = 424242;
    child.stdin = new PassThrough();
    child.stdout = fakeStdout = new PassThrough();
    child.stderr = new PassThrough();
    return child;
  };
  channel.resolveIdentity = async () => ({ pid: 424242, startTime: 1 });

  let secondResolved = false;
  const first = channel.start();
  await new Promise(r => setImmediate(r));
  const second = channel.start().then(() => { secondResolved = true; });
  await new Promise(r => setImmediate(r));
  assert.equal(spawns, 1, 'concurrent start() must only spawn once');
  assert.equal(secondResolved, false, 'second concurrent start() must wait until helper emits ready');

  fakeStdout.write('{"ready":true}\n');
  await Promise.all([first, second]);
  assert.equal(secondResolved, true);
  // Clean up fake child cleanly.
  channel.child.emit('close', 0);
});

test('MP-08/MP-11 keyboard channel preserves wire sequence id and guards malformed requests/writes',async()=>{
 const channel=new NativeKeyboardChannel({});
 channel.start=async()=>{};
 let sentId=null;
 channel.child={stdin:{write(line){
  const parsed=JSON.parse(line);
  sentId=parsed.id;
  queueMicrotask(()=>{const call=channel.pending.get(parsed.id);channel.pending.delete(parsed.id);call.resolve({applied:true});});
 }}};
 // A caller-provided id field must not overwrite the channel sequence id.
 assert.deepEqual(await channel.send({id:9999,op:'input',input:{kind:'text',text:123}}),{applied:true});
 assert.equal(sentId,1);
 await assert.rejects(channel.send(null),/refused input/);
 await assert.rejects(channel.send([]),/refused input/);
 // Synchronous stdin.write failure must not leak an entry in this.pending.
 channel.child={stdin:{write(){throw new Error('broken pipe');}}};
 await assert.rejects(channel.send({op:'input'}),/broken pipe/);
 assert.equal(channel.pending.size,0);
 assert.equal(nativeKeyboardStartupFailure(null).message,'MP-08: physical key channel unavailable');
});
