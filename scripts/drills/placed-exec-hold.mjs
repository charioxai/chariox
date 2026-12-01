// Placed exec hold drill (row 526, two kernels): the owner's `chariox exec` of a command held for
// memory on kernel A is placed with `chariox exec place` on kernel B, which holds it for memory too.
// While B holds it, A's exec list (what the CLI reads) names B's hold, and the CLI's deadline error
// names the hold it was last seen waiting for: B's, not A's. Each kernel learns its own peak for the
// command (its cwd holds a different size), so A's hold and B's hold read differently.
// usage (from the worktree root): systemd-run --unit=NAME --wait --collect -p 'Delegate=cpu memory pids' -p DelegateSubgroup=supervisor \
//   -p MemoryMax=8G -p MemorySwapMax=0 node scripts/drills/placed-exec-hold.mjs --kernel-binary K --relay-binary R --cli CLI_INDEX_JS \
//   --state-root DIR --evidence-dir DIR --label L
// Two private kernels paired through a local relay and the test owner cloud (createDrill), dev-stub agents only, no provider account.
import assert from 'node:assert/strict'
import {spawn} from 'node:child_process'
import {mkdirSync,writeFileSync,readFileSync,readdirSync,existsSync,rmSync,realpathSync} from 'node:fs'
import {createHash} from 'node:crypto'
import {join} from 'node:path'
import {setTimeout as delay} from 'node:timers/promises'
import {createDrill,until} from './orchestration-acceptance-support.mjs'
import * as requests from '../../packages/kernel-client/dist/ipc-requests.js'
import {bindProviderMcpFixture} from '../../apps/cli/scripts/lib/provider-mcp-fixture.mjs'

const flags=new Map();for(let i=2;i<process.argv.length;i+=2)flags.set(process.argv[i],process.argv[i+1])
const cli=flags.get('--cli'),label=flags.get('--label')
assert(cli&&label,'CLI and label required')
// The unit is the kernels' limited ancestor cgroup (Delegate + DelegateSubgroup=supervisor, as held-job-notices.mjs).
const ownCgroup=readFileSync('/proc/self/cgroup','utf8').trim().replace(/^0::/,'')
const limits=[];for(let dir='/sys/fs/cgroup'+ownCgroup;dir!=='/sys/fs/cgroup';dir=join(dir,'..')){try{const v=Number(readFileSync(join(dir,'memory.max'),'utf8').trim());if(Number.isFinite(v))limits.push(v)}catch{}}
assert(limits.length&&Math.min(...limits)<=8*2**30&&ownCgroup.endsWith('/supervisor'),'run inside a delegated systemd unit with MemoryMax<=8G')
writeFileSync('/sys/fs/cgroup'+ownCgroup.replace(/\/supervisor$/,'')+'/cgroup.subtree_control','+cpu +memory +pids')

const reserveGiB=Number(flags.get('--reserve-gib')??5),needA=Number(flags.get('--a-gib')??2.5),needB=Number(flags.get('--b-gib')??3.2)
const drill=await createDrill(flags,{kernelEnvironment:{CHARIOX_PROVIDER_DEV_STUB:'1'},accounts:false})
const {a,b,evidence,record,save}=drill
const out={label,at:new Date().toISOString(),memory_max:Math.min(...limits),kernel_sha256:createHash('sha256').update(readFileSync(flags.get('--kernel-binary'))).digest('hex'),kernel_a:a.status.daemon_id,kernel_b:b.status.daemon_id}
const keep=()=>save('measurements.json',out)
const bounded=(p,what,ms=120000)=>{let t;return Promise.race([p,new Promise((_,reject)=>t=setTimeout(()=>reject(Error(what+' deadline')),ms))]).finally(()=>clearTimeout(t))}
const runCommand=(k,room,operation)=>bounded(k.rpc(requests.runCommandRequest({kind:'room_workspace',session_id:room},operation)),'RunCommand').then(r=>r.RunCommand.result)
const heavyRow=execs=>execs.find(e=>e.command.some(arg=>arg.endsWith('heavy.cjs')))

// One dev-stub agent per kernel whose job declares memory it does not use: the kernel's reservation.
async function fixtureRoom(k,alias){
 const made=(await k.rpc({CreateSession:{workspace_id:join(k.dir,'work'),worktree_id:join(k.dir,'work'),alias,agent_defaults:{provider:'dev-stub',account_profile:'default',model:'runtime-mcp-fixture',permission_level:'yolo'}}})).SessionCreated
 const room=made.session.id,agent=made.agent.id
 const attachment=(await k.rpc({AttachToSession:{session_id:room,client_id:'owner-'+agent,capability_level:'FullTerminal'}})).SessionAttached.attachment.id
 await k.client.subscribeToKernelEvents(room,attachment)
 const beat=setInterval(()=>{k.rpc({HeartbeatAttachments:{attachments:[{session_id:room,attachment_id:attachment}]}}).catch(()=>{})},3000)
 const launch=await k.rpc(requests.launchProviderRunsRequest([{sessionId:room,provider:'dev-stub',accountProfile:'default',model:'runtime-mcp-fixture',effort:'low',agentId:agent,native:{nativeTui:false}}],1))
 let run=launch.ProviderRunsLaunchAccepted.provider_runs[0].provider_run
 await until(async()=>{const r=Object.values(await k.rpc(requests.getProviderRunRequest(run.id)))[0];const next=r.provider_run??r;if(next.state==='Running'){run=next;return true}return false},alias+' fixture running',60000)
 await k.rpc(requests.submitPromptRequest(room,attachment,agent,'go',[]))
 const working=async()=>{const s=(await k.rpc({GetSessionState:{session_id:room}})).SessionState;return(s.agent_tasks??s.session.agent_tasks??[]).find(t=>t.agent_id===agent&&t.state==='working')}
 await until(async()=>!!await working(),alias+' fixture task working',60000)
 const fx=bindProviderMcpFixture(run,{client:k.client,requests,sessionId:room,attachmentId:attachment})
 await fx.fixtureMcp.call('fixture/input-digest',{},{timeoutMs:10000})
 const tool=async(name,args)=>{
  const task=await working();assert(task,'active fixture task')
  const response=await fx.fixtureMcp.call('tools/call',{name,arguments:{...args,task_id:task.task_id,origin_prompt_id:task.prompt_id}},{timeoutMs:120000,rawEnvelope:true})
  if(response.error)throw Error(response.error.message)
  const value=response.result??response;assert(!value.isError,JSON.stringify(value.content).slice(0,300))
  return value.structuredContent??JSON.parse(value.content.find(c=>c.type==='text').text)
 }
 return {room,agent,tool,beat}
}
async function reserve(fixture){
 const job=(await fixture.tool('chariox.jobs.run',{command:['/bin/sleep','600'],needs:{memory_gib:reserveGiB},wait_s:0,timeout_s:900})).job_id
 await until(async()=>(await fixture.tool('chariox.jobs.status',{job_id:job})).state==='running','reservation running',60000)
 return job
}
// B learns the command's peak from one run alone, opened by its owner on B (A learns it through the CLI below).
async function runToEnd(k,room,command){
 const opened=await runCommand(k,room,{operation:'exec_open',command,timeout_ms:120000})
 for(let cursor=0;;){const r=await runCommand(k,room,{operation:'exec_read',exec_id:opened.exec_id,after_cursor:cursor,wait_ms:1000});cursor=r.output.next_cursor;if(r.output.outcome){await runCommand(k,room,{operation:'exec_close',exec_id:opened.exec_id});return r.output.outcome}}
}
const admissionLines=k=>{const rows=[];const dir=join(k.dir,'logs');for(const f of existsSync(dir)?readdirSync(dir):[])for(const l of readFileSync(join(dir,f),'utf8').split('\n')){try{const r=JSON.parse(l);if(r.component==='process_resources.admission')rows.push({message:r.message,fields:r.fields??r})}catch{}}return rows}

// The owner's terminal on A: the real CLI under an access grant the owner approves (as held-job-notices.mjs).
const holderDir=join(drill.root,'holder'),bin=join(drill.root,'bin');mkdirSync(holderDir);mkdirSync(bin)
writeFileSync(join(bin,'chariox'),`#!/bin/sh\nexec bun "${cli}" "$@"\n`,{mode:0o755})
const step=name=>{const f=x=>{try{return readFileSync(join(holderDir,name+'.'+x),'utf8')}catch{return null}};return{code:Number(f('rc')),stdout:f('out'),stderr:f('err'),ms:Number(f('ms'))}}
// The same argv on both kernels; each cwd says how much it allocates.
writeFileSync(join(holderDir,'heavy.cjs'),`const gib=Number(require('fs').readFileSync('gib','utf8'));const a=[];let n=0;const t=setInterval(()=>{for(let i=0;i<2&&n<gib*1024;i++,n++)a.push(Buffer.alloc(1<<20,1));if(n>=gib*1024){clearInterval(t);setTimeout(()=>process.exit(0),1500)}},10)`)
writeFileSync(join(a.dir,'work/gib'),String(needA));writeFileSync(join(b.dir,'work/gib'),String(needB))
const heavy=['node',join(holderDir,'heavy.cjs')]
let fa,fb,holder;const jobs=[]
try{
 fa=await fixtureRoom(a,'placed-a');fb=await fixtureRoom(b,'placed-b')
 out.grants=0
 a.client.onKernelEvent(async event=>{if(event.event!=='passkey_prompts_changed')return;for(const p of event.prompts||[])if(p.kind==='access_grant'){out.grants++;await a.rpc({RespondToInteraction:{session_id:p.session_id||'kernel-access',interaction_id:p.interaction_id,choice_id:'approve',passkey:a.passphrase}}).catch(e=>out.approval_error=String(e.message))}})
 out.b_learn=await runToEnd(b,fb.room,heavy);keep()
 assert.equal(out.b_learn.kind,'exited','B runs the heavy command once alone')
 writeFileSync(join(holderDir,'holder.sh'),`#!/bin/bash
cd "$(dirname "$0")"
run() { local name=$1; shift; local t=$(date +%s%N); "$@" > "$name.out" 2> "$name.err"; echo $? > "$name.rc"; echo $(( ($(date +%s%N) - t) / 1000000 )) > "$name.ms"; }
run grant chariox access request --until-exit
run learn chariox exec --session ${fa.room} --timeout 120 -- ${heavy.join(' ')}
touch phase1
while [ ! -e go ]; do sleep 0.2; done
run held chariox exec --session ${fa.room} --timeout ${Number(flags.get('--timeout-s')??50)} -- ${heavy.join(' ')} &
held=$!
while [ ! -e place ]; do sleep 0.2; done
run place chariox exec place --session ${fa.room} --kernel "$(cat place-kernel)" --directory ${join(b.dir,'work')} "$(cat place)"
wait $held
touch done
while [ ! -e stop ]; do sleep 0.5; done
`,{mode:0o755})
 holder=spawn('/bin/bash',[join(holderDir,'holder.sh')],{env:{...a.env,PATH:bin+':'+a.env.PATH},stdio:'ignore'});out.holder_pid=holder.pid;record('started',{label:'holder',pid:holder.pid})
 await until(async()=>existsSync(join(holderDir,'phase1')),'holder phase 1',300000)
 out.grant=step('grant');out.learn=step('learn');keep()
 assert.equal(out.grant.code,0,'the owner approves the holder grant: '+out.grant.stderr)
 assert.equal(out.learn.code,0,'A runs the heavy command once alone: '+out.learn.stderr)

 jobs.push([fa,await reserve(fa)],[fb,await reserve(fb)])
 writeFileSync(join(holderDir,'go'),'')
 // Held on A: A's exec list offers B.
 let rowA;await until(async()=>{rowA=heavyRow((await runCommand(a,fa.room,{operation:'exec_list'})).execs);return rowA?.state.kind==='queued'&&rowA.placeable_on?.length>0},'held on A and placeable',60000)
 out.held_on_a=rowA;keep()
 await delay(3000)
 writeFileSync(join(holderDir,'place-kernel'),rowA.placeable_on[0]);writeFileSync(join(holderDir,'place'),rowA.exec_id)
 await until(async()=>existsSync(join(holderDir,'place.rc')),'placement answered',120000)
 out.place=step('place');keep()
 assert.equal(out.place.code,0,'the owner places the launch on B: '+out.place.stderr)
 // Held on B, as B lists it in the Room the placement made there, and A's list the CLI reads, until the deadline.
 out.during_b_hold=[]
 while(!existsSync(join(holderDir,'done'))){
  const rooms=(await b.rpc({ListSessions:null})).SessionsListed.sessions.map(s=>s.id??s.session?.id).filter(id=>id&&id!==fb.room)
  let onB;for(const room of rooms){onB=heavyRow((await runCommand(b,room,{operation:'exec_list'}).catch(()=>({execs:[]}))).execs??[]);if(onB)break}
  const onA=heavyRow((await runCommand(a,fa.room,{operation:'exec_list'})).execs)
  out.during_b_hold.push({at:new Date().toISOString(),b:onB?.state,a:onA?.state});keep()
  await delay(2000)
 }
 const held=step('held');out.held=held
 const needOf=text=>text?.match(/memory \(about (\S+ [GM]B) needed/)?.[1]
 const bHeld=out.during_b_hold.map(r=>r.b).filter(s=>s?.kind==='queued')
 const aNamedB=out.during_b_hold.filter(r=>r.b?.kind==='queued'&&r.a?.kind==='queued'&&r.a.wait.need_bytes===r.b.wait.need_bytes)
 const errorNeed=needOf(held.stderr?.match(/did not start before the deadline: it was last seen waiting for [^\n]*/)?.[0])
 const noticeNeeds=[...(held.stderr??'').matchAll(/waiting to start for memory \(about (\S+ [GM]B) needed, \S+ [GM]B free\) on its kernel/g)].map(m=>m[1])
 const size=bytes=>{const tenths=Math.round(bytes*10/1024**3);return tenths%10===0?`${tenths/10} GB`:`${Math.floor(tenths/10)}.${tenths%10} GB`}
 out.verdict={a_need:size(rowA.state.wait.need_bytes),b_need:bHeld.length?size(bHeld.at(-1).wait.need_bytes):null,held_on_b_samples:bHeld.length,a_list_named_b_hold_samples:aNamedB.length,cli_notice_needs:noticeNeeds,cli_deadline_error_need:errorNeed}
 const v=out.verdict
 out.passed=held.code!==0&&bHeld.length>0&&v.a_need!==v.b_need&&noticeNeeds.length>0&&aNamedB.length>0&&errorNeed===v.b_need
 keep()
}catch(error){out.error=String(error.stack??error.message);keep();throw error}
finally{
 for(const [f,job] of jobs)await f.tool('chariox.jobs.cancel',{job_id:job}).catch(e=>out.cancel_error=String(e.message))
 for(const f of [fa,fb])if(f)clearInterval(f.beat)
 if(holder){writeFileSync(join(holderDir,'stop'),'');await bounded(new Promise(r=>holder.exitCode!==null||holder.signalCode!==null?r():holder.once('exit',r)),'holder exit',10000).catch(()=>{if(holder.exitCode===null&&holder.signalCode===null){assert(holder.pid>1);holder.kill('SIGKILL')}})}
 out.admission={a:admissionLines(a),b:admissionLines(b)};keep()
 // Each kernel's agent scratch folders, as agent_temp.rs names them: /tmp/cx-<home,host,port>.
 const scratch=[a,b].map(k=>{const port=Buffer.alloc(2);port.writeUInt16BE(Number(k.env.CHARIOX_KERNEL_PORT));return join('/tmp','cx-'+createHash('sha256').update(realpathSync(k.env.CHARIOX_HOME)).update(Buffer.from([0])).update('127.0.0.1').update(port).digest('hex').slice(0,16))})
 await drill.cleanup()
 for(const dir of scratch)rmSync(dir,{recursive:true,force:true})
}
