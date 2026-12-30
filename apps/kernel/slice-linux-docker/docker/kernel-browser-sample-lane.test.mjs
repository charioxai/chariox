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
test('row 3159: SampleLane bounds continuous wheel preemption without ever delaying keys or clicks behind a sample',async()=>{
 const lane=new SampleLane(30),order=[];let releaseFirst;
 const first=lane.run('wheel',async()=>{order.push('wheel-1');await new Promise(r=>releaseFirst=r);});
 await Promise.resolve();
 const sample=lane.run('sample',async()=>{order.push('sample');});
 await new Promise(r=>setTimeout(r,45));
 const wheel2=lane.run('wheel',async()=>{order.push('wheel-2');});
 releaseFirst();
 await Promise.all([first,sample,wheel2]);
 assert.deepEqual(order,['wheel-1','sample','wheel-2']);

 // Even when a sample has waited longer than starveMs, ordinary input (keys/clicks) still goes first.
 const order2=[];let release2;
 const first2=lane.run('wheel',async()=>{order2.push('wheel-1');await new Promise(r=>release2=r);});
 await Promise.resolve();
 const sample2=lane.run('sample',async()=>{order2.push('sample');});
 await new Promise(r=>setTimeout(r,45));
 const keyOrClick=lane.run('input',async()=>{order2.push('key-or-click');});
 const wheel3=lane.run('wheel',async()=>{order2.push('wheel-3');});
 release2();
 await Promise.all([first2,sample2,keyOrClick,wheel3]);
 assert.deepEqual(order2,['wheel-1','key-or-click','sample','wheel-3']);
});
