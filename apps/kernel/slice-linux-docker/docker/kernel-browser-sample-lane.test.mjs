import test from 'node:test';
import assert from 'node:assert/strict';
import {SampleLane} from './kernel-browser-sample-lane.mjs';
test('MD-DISPLAY physical input waits for viewport restoration, then precedes queued samples',async()=>{
 const lane=new SampleLane(),order=[];let release;
 const held=new Promise(r=>release=r);
 const first=lane.run('capture',async()=>{order.push('temporary-viewport');await held;order.push('restored-viewport')});
 await Promise.resolve();
 const next=lane.run('capture',async()=>order.push('next-sample'));
 const input=lane.run('input',async()=>order.push('physical-input'));
 await Promise.resolve();assert.deepEqual(order,['temporary-viewport']);
 release();await Promise.all([first,next,input]);assert.deepEqual(order,['temporary-viewport','restored-viewport','physical-input','next-sample']);
 await assert.rejects(lane.run('input',async()=>{throw Error('cancelled')}));
 assert.equal(await lane.run('capture',async()=>42),42);
});
test('row 3159: SampleLane bounds continuous wheel preemption while preserving strict FIFO order across wheel and click/key input',async()=>{
 const lane=new SampleLane(30),order=[];let releaseFirst;
 const first=lane.run('wheel',async()=>{order.push('wheel-1');await new Promise(r=>releaseFirst=r);});
 await Promise.resolve();
 const sample=lane.run('sample',async()=>{order.push('sample');});
 await new Promise(r=>setTimeout(r,45));
 const wheel2=lane.run('wheel',async()=>{order.push('wheel-2');});
 releaseFirst();
 await Promise.all([first,sample,wheel2]);
 assert.deepEqual(order,['wheel-1','sample','wheel-2']);

 // A click queued after a wheel while a sample is active must NEVER overtake the earlier wheel,
 // and both user inputs still run ahead of any queued sample.
 const order2=[];let releaseCapture;
 const activeCapture=lane.run('capture',async()=>{order2.push('active-capture');await new Promise(r=>releaseCapture=r);});
 await Promise.resolve();
 const queuedSample=lane.run('sample',async()=>{order2.push('queued-sample');});
 const earlierWheel=lane.run('wheel',async()=>{order2.push('earlier-wheel');});
 const laterClick=lane.run('input',async()=>{order2.push('later-click');});
 releaseCapture();
 await Promise.all([activeCapture,queuedSample,earlierWheel,laterClick]);
 assert.deepEqual(order2,['active-capture','earlier-wheel','later-click','queued-sample']);

 // Even when a sample has waited longer than starveMs, a queued wheel followed by a click keeps
 // wheel -> click order and neither waits behind the starved sample.
 const order3=[];let release3;
 const first3=lane.run('capture',async()=>{order3.push('capture-1');await new Promise(r=>release3=r);});
 await Promise.resolve();
 const starvedSample=lane.run('sample',async()=>{order3.push('starved-sample');});
 await new Promise(r=>setTimeout(r,45));
 const wheelBeforeClick=lane.run('wheel',async()=>{order3.push('wheel-before-click');});
 const clickAfterWheel=lane.run('input',async()=>{order3.push('click-after-wheel');});
 release3();
 await Promise.all([first3,starvedSample,wheelBeforeClick,clickAfterWheel]);
 assert.deepEqual(order3,['capture-1','wheel-before-click','click-after-wheel','starved-sample']);

 // Conversely, a click queued before a wheel still precedes a starved sample, then the starved sample runs before the trailing wheel.
 const order4=[];let release4;
 const first4=lane.run('wheel',async()=>{order4.push('wheel-1');await new Promise(r=>release4=r);});
 await Promise.resolve();
 const sample4=lane.run('sample',async()=>{order4.push('sample');});
 await new Promise(r=>setTimeout(r,45));
 const keyOrClick=lane.run('input',async()=>{order4.push('key-or-click');});
 const wheel3=lane.run('wheel',async()=>{order4.push('wheel-3');});
 release4();
 await Promise.all([first4,sample4,keyOrClick,wheel3]);
 assert.deepEqual(order4,['wheel-1','key-or-click','sample','wheel-3']);
});
