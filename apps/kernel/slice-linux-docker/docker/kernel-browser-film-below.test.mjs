// Row 1363: the film below the page of the phone's own screen, on Node's side.
import test from 'node:test';import assert from 'node:assert/strict';
import {setTimeout as delay} from 'node:timers/promises';
import {filmBelow,hideFilms} from './kernel-browser-film-below.mjs';
import {NativeWorkerControl,retireNativeStates} from './kernel-browser-native-worker.mjs';
import {DisplayStream} from './kernel-browser-display.mjs';

const spot={place:[0,130.2,432,242.4],view:[432,912]},screen='/run/user/1000/wayland-0';
// A worker as Node sees it: what it is told, and answers in the order of the requests.
function rig({answer=()=>({film:true}),shows=true,targets=false}={}){
 const log=[],state={targets,alive:true,valid:true,published:true,occluded:false};
 const child={stdin:{write(bytes,done){for(const line of bytes.trim().split('\n')){
   const command=JSON.parse(line),[name]=Object.keys(command);log.push(command);
   const id=command[name]?.id;
   if(name==='film'||name==='film_hide'||name==='crop')queueMicrotask(()=>{if(!worker.closed)worker.receive({reply:id},Buffer.from(JSON.stringify(name==='film'?answer(command.film):{film:false})));});
   if(name==='film_allow'&&shows&&!child.told){child.told=true;queueMicrotask(()=>worker.film?.news(true));}
  }done?.();}},stdio:[,,,{write(line){const [number,only]=line.trim().split(' ');log.push({retired:Number(number),...(only?{only}:{})});},writableLength:0}],kill(){log.push('killed');}};
 const worker=new NativeWorkerControl(child,()=>{});
 const source={nativeWorker:worker,attested:true,valid:()=>state.valid,regions:{tracker:()=>({targets:state.targets})},occluded:async()=>state.occluded,
  park(value){log.push({pause:value});},fence(){}};
 const stream=new DisplayStream({subscription_id:'s',tab_id:'t',device_scale_factor:2,codec:'avc1.420033',bitrate:8e6},{encoder:{close:async()=>{},nativeSession:'e',nativeRetireState:encoder=>worker.retireState(encoder)}});
 Object.assign(stream,{regionTarget:{kind:'region'},regionSource:source,regionWindow:{isCurrent:()=>true},regionLease:{isAlive:()=>state.alive,publishCurrent:async()=>state.published}});
 const timings=[],host={displays:new Map([['s',stream]]),displaySessions:{require:id=>host.displays.get(id)},armDisplayExpiry(){},timing:name=>timings.push(name),cpuGovernor:{setParked:(id,value)=>log.push({governor:value})}};
 const ask=value=>filmBelow(host,{subscription_id:'s',generation:1,...value},'owner');
 const close=async()=>{await stream.close();worker.close();};
 return {log,state,worker,source,stream,host,timings,ask,close,child};
}
const names=log=>log.map(entry=>typeof entry==='string'?entry:Object.keys(entry)[0]);
const reason=r=>r.timings.filter(name=>name.startsWith('film_below_ended')).at(-1)?.slice(17);

test('row 1363 the page may open its hole only after the first picture; the encoded stream rests meanwhile',async()=>{
 const r=rig({shows:false});
 try{
  let answered=false;const asked=r.ask({spot,screen}).then(value=>{answered=true;return value;});
  await delay(30);
  assert.equal(answered,false,'no picture yet: the page keeps its own');
  assert.deepEqual(r.log[0].film,{id:1,screen,spot});
  assert.ok(names(r.log).indexOf('pause')<names(r.log).indexOf('film_allow'),'the stream rests first');
  assert.equal(r.stream.silent,true);assert.equal(r.stream.parked,false,'a resting stream is still watched');
  r.worker.film.news(true);
  assert.deepEqual(await asked,{film:true});
  await delay(260);
  const permits=r.log.filter(entry=>entry.film_allow).map(entry=>entry.film_allow);
  assert.ok(permits.length>=3,'the permission is renewed');
  assert.ok(permits.every(({generation,until_ms})=>generation===permits[0].generation&&until_ms-Date.now()<=300),'each one is short');
 }finally{await r.close();}
});

test('row 1363 every retiring event ends the film on the pipe, before anything else, and wakes the stream',async()=>{
 const r=rig();
 try{
  assert.deepEqual(await r.ask({spot,screen}),{film:true});
  const {generation}=r.worker.film;r.log.length=0;
  retireNativeStates();
  assert.deepEqual(r.log[0],{retired:generation},'synchronously, and first');
  assert.equal(r.stream.film,null);assert.equal(r.stream.silent,false);assert.equal(reason(r),'retired');
  await delay(150);
  assert.ok(!r.log.some(entry=>entry.film_allow),'no permission follows');
  // A second film gets a generation the worker has not heard to be spent.
  r.child.told=false;
  assert.deepEqual(await r.ask({spot,screen}),{film:true});
  assert.ok(r.worker.film.generation>generation);
 }finally{await r.close();}
});

test('row 1363 an encoder that ends its own record leaves the film, under a new generation at once',async()=>{
 const r=rig();
 try{
  await r.ask({spot,screen});
  const {generation}=r.worker.film;r.worker.retiredAt=-Infinity;
  assert.ok(r.worker.arm({encoder:'e',bitrate:8e6,reduced:false,until_ms:1}));
  r.log.length=0;r.worker.retireState('e');
  assert.ok(r.log[0].retired>generation);
  assert.equal(r.log[0].only,'encoder','the worker keeps the film on the glass: hidden for one picture it leaves the hole dark');
  assert.equal(r.log[1].film_allow.generation,r.log[0].retired+1);
  assert.equal(r.stream.film,r.worker.film);
 }finally{await r.close();}
});

test('row 1363 an encoder that ends takes a film with it that is no longer allowed',async()=>{
 const r=rig();
 try{
  await r.ask({spot,screen});
  r.worker.retiredAt=-Infinity;assert.ok(r.worker.arm({encoder:'e',bitrate:8e6,reduced:false,until_ms:1}));
  // A protected field appeared since the last look, and the encoder ends because of it.
  r.state.targets=true;r.log.length=0;r.worker.retireState('e');
  assert.equal(r.log[0].only,undefined,'the worker takes it off the glass with this very line');
  assert.ok(!names(r.log).includes('film_allow'));
  assert.equal(r.worker.film,null);assert.equal(r.stream.film,null);assert.equal(reason(r),'retired');
 }finally{await r.close();}
});

test('row 1363 whatever makes a leased frame wrong ends the film within a moment',async()=>{
 const cases={
  'a protected field appears':r=>{r.state.targets=true;},
  'the region retires':r=>{r.state.alive=false;},
  'the window is another one':r=>{r.state.valid=false;},
  'the live check fails':r=>{r.state.published=false;},
  'the browser draws a menu over the region':r=>{r.state.occluded=true;},
  'another source takes over':r=>{r.stream.regionSource={...r.source};},
  'nobody watches':r=>{r.stream.park(true,true);},
  'the screen program is gone':r=>{r.worker.film.news(false);},
  'the worker ends':r=>{r.worker.fence();},
  'the page of the browser scrolls':r=>{r.worker.film.end('moved');},
 };
 await Promise.all(Object.entries(cases).map(async([name,act])=>{
  const r=rig();
  try{
   assert.deepEqual(await r.ask({spot,screen}),{film:true},name);
   act(r);await delay(420);
   assert.equal(r.stream.film,null,name);
   const last=r.log.findLastIndex(entry=>entry.film_allow),spent=r.log.findLastIndex(entry=>entry.retired||entry==='killed');
   assert.ok(spent>last,`${name}: the worker is told last that it is over`);
  }finally{await r.close();}
 }));
});

test('row 1363 the page takes its pictures back: the stream wakes, the film waits for the page, not for ever',async()=>{
 const r=rig();
 try{
  await r.ask({spot,screen});
  assert.deepEqual(await r.ask({}),{film:true},'still there while the page has no picture');
  assert.equal(r.stream.silent,false);assert.ok(r.stream.film);
  assert.deepEqual(await r.ask({spot,screen}),{film:false,refused:'not_now'});
  assert.deepEqual(await r.ask({}),{film:false},'the page shows its own now');
  assert.equal(r.stream.film,null);
  r.child.told=false;await r.ask({spot,screen});await r.ask({});
  await delay(1500);
  assert.ok(r.stream.film,'a busy page waits up to 1.2 s for its picture, and its hole must not lose the film before');
  await delay(1200);
  assert.equal(r.stream.film,null,'a page that never comes back does not keep the film');
  assert.deepEqual(await r.ask({}),{film:false});
 }finally{await r.close();}
});

test('row 1363 refusals keep today\'s way: no screen, no native region, a screen that cannot, no picture, a second caller',async()=>{
 const r=rig({answer:()=>({film:false,refused:'unsupported'})}),mute=rig({shows:false}),field=rig({targets:true});
 try{
  assert.deepEqual(await r.ask({spot}),{film:false,refused:'not_this_screen'});
  assert.deepEqual(await r.ask({spot,screen:'wayland-0'}),{film:false,refused:'not_this_screen'});
  assert.deepEqual(await r.ask({spot,screen}),{film:false,refused:'unsupported'});
  assert.equal(r.stream.silent,false,'the stream never rested');
  assert.deepEqual(await mute.ask({spot,screen}),{film:false,refused:'no_picture'});
  assert.equal(mute.stream.silent,false);
  assert.deepEqual(await field.ask({spot,screen}),{film:false,refused:'not_now'});
  assert.ok(!field.log.some(entry=>entry.film?.screen),'the worker is not even asked');
  for(const bad of [{place:[0,0,1],view:[1,1]},{place:[0,0,1,NaN],view:[1,1]},{...spot,pid:1}])await assert.rejects(r.ask({spot:bad,screen}));
  await assert.rejects(r.ask({spot,screen,_agent_input:true}),error=>error.code==='user_domain_not_granted');
  r.stream.regionTarget={kind:'visible_page'};
  assert.deepEqual(await r.ask({spot,screen}),{film:false,refused:'no_native_region'});
 }finally{await Promise.all([r,mute,field].map(one=>one.close()));}
});

test('row 1363 the lock takes every film off the glass before it is answered',async()=>{
 const r=rig();
 try{
  await r.ask({spot,screen});r.log.length=0;
  assert.deepEqual(await hideFilms(r.host),{hidden:1});
  assert.ok(r.log[0].retired);assert.ok(names(r.log).includes('film_hide'));
  assert.equal(r.stream.film,null);
  assert.deepEqual(await hideFilms(r.host),{hidden:0});
 }finally{await r.close();}
});

test('row 1363 a hole that moves keeps the film; another size or a refusal ends it',async()=>{
 let next={film:true,pictures:7};const r=rig({answer:()=>next});
 try{
  await r.ask({spot,screen});r.log.length=0;
  const moved={...spot,place:[0,90,432,242.4]};
  assert.deepEqual(await r.ask({spot:moved,screen}),{film:true,pictures:7});
  assert.deepEqual(r.log.find(entry=>entry.film).film.spot,moved);
  next={film:false,refused:'page not on the whole screen'};
  assert.deepEqual(await r.ask({spot:moved,screen}),{film:false,refused:'page not on the whole screen'});
  assert.equal(r.stream.film,null);
 }finally{await r.close();}
});

test('row 1363 a check that is only late lets the last picture stand, and the film goes on after it',async()=>{
 const r=rig(),allowed=()=>r.log.filter(entry=>entry.film_allow).length;
 try{
  assert.deepEqual(await r.ask({spot,screen}),{film:true});
  let answer;r.source.occluded=()=>new Promise(resolve=>{answer=()=>resolve(false);});
  await delay(650);const stood=allowed();await delay(250);
  assert.ok(r.stream.film&&reason(r)===undefined,'a late check takes no film away');
  assert.equal(allowed(),stood,'without a fresh check the worker gets no permission, so nothing new is shown');
  r.source.occluded=async()=>r.state.occluded;answer();await delay(30);
  assert.ok(allowed()>stood,'the answer lets it go on at once');
  // The whole machine stands still for longer than a permission lasts.
  const until=performance.now()+600;while(performance.now()<until);
  await delay(150);assert.ok(r.stream.film,'a standstill takes no film away');
  r.state.occluded=true;await delay(320);assert.equal(r.stream.film,null,'a check that says no still ends it');
 }finally{await r.close();}
});

test('row 1363 no permission reaches beyond the time a check counts, also when an encoder ends meanwhile',async()=>{
 const r=rig(),allows=()=>r.log.filter(entry=>entry.film_allow).map(entry=>entry.film_allow);
 try{
  assert.deepEqual(await r.ask({spot,screen}),{film:true});
  let answer;r.source.occluded=()=>new Promise(resolve=>{answer=()=>resolve(false);});
  await delay(650);const film=r.stream.film,checked=Date.now()-(performance.now()-film.lastVerified);
  for(const {until_ms} of allows())assert.ok(until_ms<=checked+400+5,`a permission ends ${Math.round(until_ms-checked)} ms after the last check`);
  const given=allows().length;film.generation=++r.worker.generation;film.permit();
  assert.equal(allows().length,given,'an encoder that ends while the check is late brings no new permission');
  answer();await delay(20);assert.ok(allows().length>given,'the answer does');
 }finally{await r.close();}
});

test('row 1363 a check that never answers ends the film after a moment',async()=>{
 const r=rig();
 try{
  assert.deepEqual(await r.ask({spot,screen}),{film:true});
  r.source.occluded=()=>new Promise(()=>{});await delay(1450);
  assert.equal(r.stream.film,null);assert.equal(reason(r),'not_current');
 }finally{await r.close();}
});

test('row 1363 the permission follows the clock the worker reads, also after the phone slept or its clock was set',async t=>{
 const r=rig(),real=Date.now;
 try{
  // performance.now() stands still while a phone sleeps, and no process sees its own start move with the clock.
  t.mock.method(Date,'now',()=>real()+13_000);
  assert.deepEqual(await r.ask({spot,screen}),{film:true});
  const {until_ms}=r.log.findLast(entry=>entry.film_allow).film_allow,left=until_ms-Date.now();
  assert.ok(left>100&&left<=300,`the permission ends in ${left} ms`);
 }finally{t.mock.restoreAll();await r.close();}
});

test('row 1363 a page that wants its pictures back while the film still opens keeps its stream',async()=>{
 const r=rig();
 try{
  const asked=r.ask({spot,screen});
  assert.deepEqual(await r.ask({}),{film:true});
  assert.deepEqual(await asked,{film:false,refused:'left'});
  assert.ok(!r.log.some(entry=>entry.pause===true),'the stream never rested');
  assert.ok(!r.log.some(entry=>entry.film_allow),'the film was never shown');
  assert.equal(r.stream.film,null);
 }finally{await r.close();}
});
test('row 1363 a film that ends while its last check still runs is never opened in the worker',async()=>{
 const r=rig();
 try{
  let checked;r.source.occluded=()=>new Promise(resolve=>{checked=resolve;});
  const asked=r.ask({spot,screen});
  for(let i=0;i<50&&!checked;i++)await delay(2);
  r.stream.film.end('locked');checked(false);
  assert.deepEqual(await asked,{film:false,refused:'locked'});await delay(20);
  assert.equal(r.log.some(entry=>entry.film?.screen),false,'no surface without an owner');
  assert.equal(r.stream.film,null);
 }finally{await r.close();}
});
