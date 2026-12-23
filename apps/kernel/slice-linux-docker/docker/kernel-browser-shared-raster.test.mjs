// MP-08/MP-10/MP-11: immutable pooled leases and stale release rejection.
import test from 'node:test';import assert from 'node:assert/strict';
import {SharedRasterPool} from './kernel-browser-shared-raster.mjs';
test('MP-08/MP-10/MP-11 a native region lease accepts only its kernel-configured raster size',()=>{
 const p=new SharedRasterPool('/private',()=>{},{width:1280,height:174});
 const raw=p.apply({slot:0,serial:1,width:1280,height:174});
 raw.release();
 assert.throws(()=>p.apply({slot:0,serial:2,width:1280,height:800}),/bound/);
 assert.throws(()=>new SharedRasterPool('/private',()=>{},{width:1280,height:175}),/geometry/);
 assert.throws(()=>new SharedRasterPool('/private',()=>{}).apply({slot:0,serial:1,width:1280,height:174}),/bound/);
});
test('MP-08/MP-10 pooled small damage uses bounded exact region reads without a full raster copy',async()=>{
 const {mkdtemp,writeFile,rm,chmod}=await import('node:fs/promises');const {tmpdir}=await import('node:os');const path=await import('node:path');
 const {nativeDamageTiles}=await import('./kernel-browser-tiles.mjs');const {decodePng}=await import('./kernel-browser-pixels.mjs');
 const root=await mkdtemp(path.join(tmpdir(),'chariox-pool-region-'));let raw;
 try{
  const data=Buffer.alloc(1280*800*4);for(let n=0;n<data.length;n+=4){data[n]=32;data[n+1]=64;data[n+2]=128}
  const file=path.join(root,'0');await writeFile(file,data,{mode:0o600});
  raw=new SharedRasterPool(root,()=>{}).apply({slot:0,serial:1,width:1280,height:800,damage:[1248,0,1280,32]});
  assert.equal(nativeDamageTiles(raw,true),true,'leased shared bytes must retain sparse exact eligibility');
  const tiles=nativeDamageTiles(raw);assert.equal(tiles.length,1);
  assert.deepEqual([...decodePng(tiles[0].data_base64).pixels.subarray(0,4)],[128,64,32,255]);
  assert.throws(()=>raw.readRegion(-1,0,32,32),/region/);assert.throws(()=>raw.readRegion(0,0,1280,800),/region/);
  await chmod(file,0o644);assert.throws(()=>raw.readRegion(0,0,32,32),/owner/);
  await chmod(file,0o600);raw.release();assert.throws(()=>raw.readRegion(0,0,32,32),/retired/);raw=null;
 }finally{raw?.release();await rm(root,{recursive:true,force:true})}
});
test('MP-11 writer cannot reuse a slot while any encoder holds its raster',()=>{
 const releases=[];const p=new SharedRasterPool('/private',(slot,serial)=>releases.push([slot,serial]));
 const header={slot:0,serial:1,width:1920,height:1080};const raw=p.apply(header);
 raw.retain();raw.release();assert.throws(()=>p.apply({...header,serial:2}),/lease/);assert.deepEqual(releases,[]);
 raw.release();assert.deepEqual(releases,[[0,1]]);assert.throws(()=>raw.retain(),/retired/);assert.throws(()=>raw.release(),/duplicate/);
 const next=p.apply({...header,serial:2});next.release();assert.deepEqual(releases,[[0,1],[0,2]]);
 assert(!JSON.stringify(raw).includes('pixels'));assert.throws(()=>p.apply({...header,slot:6}),/bound/);
});

test('MP-10 attestation reads one snapshot rather than one file per channel',async()=>{
 const {mkdtemp,writeFile,rm}=await import('node:fs/promises');const {tmpdir}=await import('node:os');const path=await import('node:path');
 const root=await mkdtemp(path.join(tmpdir(),'chariox-pool-test-'));
 try{
  const data=Buffer.alloc(1280*800*4,12);await writeFile(path.join(root,'0'),data,{mode:0o600});
  const raw=new SharedRasterPool(root,()=>{}).apply({slot:0,serial:1,width:1280,height:800});
  const snapshot=raw.pixels;assert.strictEqual(raw.pixels,snapshot);assert.equal(snapshot.length,data.length);raw.release();
  assert.throws(()=>raw.pixels,/retired/);
 }finally{await rm(root,{recursive:true,force:true})}
});

test('MP-08/MP-10/MP-11 private masking copies are detached from the lease and reject changed ownership or retired data',async()=>{
 const {mkdtemp,writeFile,chmod,rm}=await import('node:fs/promises');const {tmpdir}=await import('node:os');const path=await import('node:path');
 const root=await mkdtemp(path.join(tmpdir(),'chariox-mask-copy-'));let raw;
 try{
  const file=path.join(root,'0');await writeFile(file,Buffer.alloc(1280*800*4,17),{mode:0o600});
  raw=new SharedRasterPool(root,()=>{}).apply({slot:0,serial:1,width:1280,height:800});
  const a=raw.copyPixels(),b=raw.copyPixels();a.fill(0);assert.equal(b[0],17);assert.equal(raw.pixels[0],17);
  await chmod(file,0o644);assert.throws(()=>raw.copyPixels(),/owner/);await chmod(file,0o600);
  raw.release();assert.throws(()=>raw.copyPixels(),/retired/);raw=null;
 }finally{raw?.release();await rm(root,{recursive:true,force:true})}
});

test('Row 1449: SharedRasterPool enforces O_NOFOLLOW/mode checks on raw.pixels and closes fd on checkedFile failure', async () => {
  const { chmod, mkdtemp, readdir, rm, symlink, writeFile } = await import('node:fs/promises');
  const os = await import('node:os');
  const path = await import('node:path');
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-shared-raster-'));
  try {
    const geometry = { width: 4, height: 4 };
    const size = geometry.width * geometry.height * 4;
    const released = [];
    const pool = new SharedRasterPool(root, (slot, serial) => released.push([slot, serial]), geometry);

    // 1) Symlink slot must be rejected by raw.pixels just like copyPixels().
    const external = path.join(root, 'external.bin');
    await writeFile(external, Buffer.alloc(size, 7), { mode: 0o600 });
    await symlink(external, path.join(root, '0'));
    const symRaw = pool.apply({ slot: 0, serial: 1, width: 4, height: 4, signature: '0123456789abcdef' });
    assert.throws(() => symRaw.pixels, /ELOOP|shared region/);
    symRaw.release();

    // 2) World/group-readable slot (0o644) must be rejected by raw.pixels and must not leak an open fd.
    const slot1 = path.join(root, '1');
    await writeFile(slot1, Buffer.alloc(size, 5), { mode: 0o644 });
    await chmod(slot1, 0o644);
    const badModeRaw = pool.apply({ slot: 1, serial: 2, width: 4, height: 4, signature: '0123456789abcdef' });
    const fdsBefore = (await readdir('/proc/self/fd')).length;
    assert.throws(() => badModeRaw.copyPixels(), /shared region owner\/size/);
    assert.throws(() => badModeRaw.pixels, /shared region owner\/size/);
    const fdsAfter = (await readdir('/proc/self/fd')).length;
    assert.equal(fdsAfter, fdsBefore, 'rejected checkedFile() must not leak an open file descriptor');
    badModeRaw.release();

    // 3) Valid 0o600 slot reads cleanly via pixels, copyPixels, and readRegion, then retires cleanly.
    const slot2 = path.join(root, '2');
    const payload = Buffer.alloc(size, 9);
    await writeFile(slot2, payload, { mode: 0o600 });
    await chmod(slot2, 0o600);
    const okRaw = pool.apply({ slot: 2, serial: 3, width: 4, height: 4, signature: '0123456789abcdef' });
    assert.deepEqual(okRaw.pixels, payload);
    assert.deepEqual(okRaw.copyPixels(), payload);
    assert.deepEqual(okRaw.readRegion(0, 0, 2, 2), Buffer.alloc(16, 9));
    okRaw.release();
    assert.equal(pool.slots.has(2), false);
    assert.deepEqual(released, [[0, 1], [1, 2], [2, 3]]);
    assert.throws(() => okRaw.pixels, /retired raster/);
    assert.throws(() => okRaw.release(), /duplicate raster release/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
