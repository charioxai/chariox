// MP-08/MP-10: reduced motion engages only under measured host saturation.
import test from 'node:test';import assert from 'node:assert/strict';
import {CpuContention} from './kernel-browser-contention.mjs';
test('MP-08/MP-10 contention fallback engages on saturation, holds, and releases with hysteresis',()=>{
 let at=0,busy=0,idle=0;const stat=()=>`cpu  ${busy} 0 0 ${idle} 0 0 0 0 0 0\n`;
 const c=new CpuContention({read:stat,now:()=>at});
 const step=(ms,busyShare)=>{at+=ms;busy+=ms*busyShare;idle+=ms*(1-busyShare);return c.engaged()};
 assert.equal(c.engaged(),false,'no measurement yet');
 assert.equal(step(600,.5),false,'a half-idle host keeps native motion');
 assert.equal(step(600,.95),false,'a short burst keeps native motion');
 assert.equal(step(600,.5),false);
 for(let n=0;n<4;n++)step(600,.95);
 assert.equal(step(600,.95),true,'sustained saturation engages the fallback');
 assert.equal(step(600,.2),true,'held at least ten seconds');
 for(let n=0;n<16;n++)step(600,.2);
 assert.equal(step(600,.2),false,'released after the hold and five clear seconds');
 assert.equal(new CpuContention({read:()=>{throw Error('no proc')}}).engaged(),false,'unmeasurable hosts stay native');
});

test('Row 1449: CpuContention clamps non-monotonic iowait deltas, requires cpu header, and throttles failed reads',()=>{
 let at=0,reads=0;
 const failing=new CpuContention({read:()=>{reads++;throw Error('ENOENT');},now:()=>at});
 assert.equal(failing.engaged(),false);
 at=100;
 assert.equal(failing.engaged(),false);
 assert.equal(reads,1,'failed /proc/stat reads must be throttled for 500 ms');
 at=500;
 assert.equal(failing.engaged(),false);
 assert.equal(reads,2,'failed /proc/stat read may retry after 500 ms');

 let line='cpu  100 0 0 100 20 0 0 0 0 0\n';
 const c=new CpuContention({read:()=>line,now:()=>at});
 at=1000;assert.equal(c.probe(),null);
 // Kernel iowait counter dips from 20 -> 10 while user ticks rise by 15 -> net idle delta is negative.
 at=1600;line='cpu  115 0 0 100 10 0 0 0 0 0\n';
 const idle=c.probe();
 assert.ok(idle>=0&&idle<=1,`clamped idle fraction expected in [0,1], got ${idle}`);
 // Non-cpu header line must be ignored without corrupting idle.
 at=2200;line='intr 10 20 30 40 50\n';
 assert.equal(c.probe(),idle);
});
