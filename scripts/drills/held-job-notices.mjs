// Held-job notices drill (rows 779, 526, 709): a kernel in an 8 GB systemd unit (the emulated machine).
//   779  an agent's job held for memory: jobs.status and jobs.list name the room it was held from and
//        each reservation that took it (this agent's running job by id), not only "wait".
//   526  `chariox exec` of a command held for memory says on stderr what it waits for while held, and
//        its deadline error names the hold it was last seen waiting for; a trivial exec returns at once.
//   709  an agent's job runs with its agent's own TMPDIR (/tmp/cx-*/room/agent), not the kernel's.
// usage: systemd-run --unit=NAME --wait --collect -p 'Delegate=cpu memory pids' -p DelegateSubgroup=supervisor -p MemoryMax=8G -p MemorySwapMax=0 \
//   node scripts/drills/held-job-notices.mjs --kernel-binary K --cli CLI_INDEX_JS --state-root DIR --evidence-dir DIR --label L
// It starts its own kernel; nothing it starts can use more than the unit's MemoryMax of the host.
// CLI_INDEX_JS is a built apps/cli/dist/index.js (run with bun); for a base run, a copy of dist whose exec-command.js is built from the base source.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {mkdirSync,mkdtempSync,writeFileSync,openSync,rmSync,readFileSync,readdirSync,cpSync,realpathSync,existsSync} from 'node:fs';
import {createServer} from 'node:net';
import {createHash,randomBytes} from 'node:crypto';
import {fileURLToPath} from 'node:url';
import {join,resolve} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
const tree=fileURLToPath(new URL('../../',import.meta.url)).replace(/\/$/,'');
export const HELD_WAIT_NOTICE_RE=/waiting to start for memory \(about .+ needed, .+ free\) on its kernel/;
export const HELD_DEADLINE_RE=/did not start before the deadline: it was last seen waiting for memory \(about .+ needed, .+ free\)/;

export function validateDrillFlags(flags,repoTree=tree){
  const binary=flags.get('--kernel-binary'),cli=flags.get('--cli'),label=flags.get('--label');
  const rawStateRoot=flags.get('--state-root'),rawEvidence=flags.get('--evidence-dir');
  assert(typeof rawStateRoot==='string'&&rawStateRoot.trim().length>0,'--state-root is required');
  assert(typeof rawEvidence==='string'&&rawEvidence.trim().length>0,'--evidence-dir is required');
  assert(binary&&cli&&label,'kernel binary, CLI, label and evidence directory required');
  assert(!rawStateRoot.split('/').includes('..'),'--state-root must not contain ..');
  assert(!rawEvidence.split('/').includes('..'),'--evidence-dir must not contain ..');
  const parent=resolve(rawStateRoot),evidence=resolve(rawEvidence),resolvedTree=resolve(repoTree);
  assert(parent.startsWith('/root/.chariox/dev/')&&parent!=='/root/.chariox/dev','a lane directory under /root/.chariox/dev/ is required');
  assert(evidence!==parent,'evidence directory must not equal --state-root');
  assert(evidence!==resolvedTree&&!evidence.startsWith(resolvedTree+'/'),'evidence directory must stay outside the repository checkout');
  return {binary,cli,label,parent,evidence};
}

export async function observeHeldNoticeWhileWaiting({holderDir,readStep,pollMs=100,timeoutMs=180000,onTick}){
  const errPath=join(holderDir,'held.err'),donePath=join(holderDir,'done');
  const startedAt=Date.now(),deadline=startedAt+timeoutMs;
  let sawNoticeWhileWaiting=false,noticeWhileWaitingMs=null;
  while(Date.now()<deadline){
    onTick?.();
    const doneNow=existsSync(donePath);
    if(!doneNow&&!sawNoticeWhileWaiting&&existsSync(errPath)){
      const errText=readFileSync(errPath,'utf8');
      if(HELD_WAIT_NOTICE_RE.test(errText)){
        sawNoticeWhileWaiting=true;
        noticeWhileWaitingMs=Date.now()-startedAt;
      }
    }
    if(doneNow)break;
    await delay(pollMs);
  }
  if(!existsSync(donePath))throw Error('held exec ended deadline');
  const heldExec=readStep('held');
  return {
    sawNoticeWhileWaiting,
    noticeWhileWaitingMs,
    heldExec,
    heldPass:sawNoticeWhileWaiting
      &&heldExec.code!==0
      &&HELD_WAIT_NOTICE_RE.test(heldExec.stderr??'')
      &&HELD_DEADLINE_RE.test(heldExec.stderr??''),
  };
}

async function main(){
const {LocalIpcClient}=await import(tree+'/packages/kernel-client/dist/ipc.js');
const requests=await import(tree+'/packages/kernel-client/dist/ipc-requests.js');
const {bindProviderMcpFixture}=await import(tree+'/apps/cli/scripts/lib/provider-mcp-fixture.mjs');
const flags=new Map();for(let i=2;i<process.argv.length;i+=2)flags.set(process.argv[i],process.argv[i+1]);
// --state-root names a lane directory; the drill makes its own fresh child there and removes only that.
const {binary,cli,label,parent,evidence}=validateDrillFlags(flags,tree);
mkdirSync(parent,{recursive:true,mode:0o700});
const root=mkdtempSync(join(parent,'held-job-notices-'));
assert(!evidence.startsWith(root+'/')&&evidence!==root,'evidence stays outside the drill state');
// The unit is the kernel's limited ancestor cgroup (Delegate + DelegateSubgroup=supervisor, as run-admission-holds.sh).
const ownCgroup=readFileSync('/proc/self/cgroup','utf8').trim().replace(/^0::/,'');
const limits=[];for(let dir='/sys/fs/cgroup'+ownCgroup;dir!=='/sys/fs/cgroup';dir=join(dir,'..')){try{const v=Number(readFileSync(join(dir,'memory.max'),'utf8').trim());if(Number.isFinite(v))limits.push(v)}catch{}}
const limit=Math.min(...limits);
assert(limits.length&&limit<=8*2**30&&ownCgroup.endsWith('/supervisor'),'run inside a delegated systemd unit with MemoryMax<=8G');
writeFileSync('/sys/fs/cgroup'+ownCgroup.replace(/\/supervisor$/,'')+'/cgroup.subtree_control','+cpu +memory +pids');
mkdirSync(evidence,{recursive:true});
for(const sub of ['home','tmp','chariox','logs','history','work','config','cache','state'])mkdirSync(join(root,sub),{recursive:true,mode:0o700});
const port=async()=>{const s=createServer();await new Promise(r=>s.listen(0,'127.0.0.1',r));const n=s.address().port;await new Promise(r=>s.close(r));return n};
const ports=await Promise.all(Array.from({length:5},port));
writeFileSync(join(root,'chariox/config.toml'),`[credential_vault]\nbackend = "chariox_encrypted"\npath = "${root}/chariox/vault.json"\nunlock_policy = "kernel_init"\n[state]\npath = "${root}/chariox/state.db"\n`,{mode:0o600});
const env={PATH:process.env.PATH,HOME:join(root,'home'),TMPDIR:join(root,'tmp'),IS_SANDBOX:'1',SHELL:'/bin/bash',CHARIOX_PROVIDER_DEV_STUB:'1',CHARIOX_HOME:join(root,'chariox'),CHARIOX_LOG_DIR:join(root,'logs'),CHARIOX_SESSION_HISTORY_DIR:join(root,'history'),CHARIOX_DAEMON_SOCKET:join(root,'daemon.sock'),CHARIOX_DAEMON_ALIAS:'held-'+label,CHARIOX_MACHINE_ALIAS:'held-'+label,CHARIOX_KERNEL_PORT:String(ports[0]),CHARIOX_MCP_PORT:String(ports[1]),CHARIOX_OPENCODE_PORT:String(ports[2]),CHARIOX_CODEX_PORT:String(ports[3]),CHARIOX_KERNEL_BROWSER_PORT:String(ports[4]),XDG_CONFIG_HOME:join(root,'config'),XDG_CACHE_HOME:join(root,'cache'),XDG_STATE_HOME:join(root,'state')};
let child,client;const out={label,at:new Date().toISOString(),memory_max:limit,cells:{},binary_sha256:createHash('sha256').update(readFileSync(binary)).digest('hex'),cli,head:flags.get('--head')};
const save=()=>writeFileSync(join(evidence,'measurements.json'),JSON.stringify(out,null,2)+'\n');
const log=openSync(join(evidence,'kernel.log'),'a',0o600);
async function bounded(p,what,ms=120000){let t;try{return await Promise.race([p,new Promise((_,reject)=>t=setTimeout(()=>reject(Error(what+' deadline')),ms))])}finally{clearTimeout(t)}}
async function start(){child=spawn(binary,[],{env,stdio:['ignore',log,log]});out.kernel_pid=child.pid;client=new LocalIpcClient(`ws://127.0.0.1:${ports[0]}/kernel`,{localAuthEnvironment:env,controlRequestRetryDeadlineMs:1000});for(let i=0;i<120;i++){assert(child.exitCode===null&&child.signalCode===null,'kernel exited');try{if((await client.send({RelayStatus:null})).RelayStatus)return}catch{}await delay(250)}throw Error('startup deadline')}
async function stop(){await client?.close();if(child?.exitCode===null&&child.signalCode===null){assert(Number.isSafeInteger(child.pid)&&child.pid>1);child.kill('SIGTERM');for(let i=0;i<100&&child.exitCode===null&&child.signalCode===null;i++)await delay(100);if(child.exitCode===null&&child.signalCode===null)child.kill('SIGKILL');await bounded(new Promise(r=>child.exitCode!==null||child.signalCode!==null?r():child.once('exit',r)),'stop',10000)}}
const rpc=async request=>{const value=await bounded(client.send(request),Object.keys(request)[0]);if(value.Error)throw Error(value.Error.message);return value};
async function until(check,why,ms=30000){const end=Date.now()+ms;while(Date.now()<end){assert(child.exitCode===null&&child.signalCode===null,'kernel exited while '+why);if(await check())return;await delay(100)}throw Error(why+' deadline')}
async function caller(room,agent,attachment,run){
 const fx=bindProviderMcpFixture(run,{client,requests,sessionId:room,attachmentId:attachment});
 await fx.fixtureMcp.call('fixture/input-digest',{},{timeoutMs:10000});
 let origin,workId;
 return async(name,args)=>{
  for(let attempt=0;attempt<4;attempt++){
   const state=(await rpc({GetSessionState:{session_id:room}})).SessionState;
   const task=(state.agent_work??state.session.agent_work??[]).find(t=>t.agent_id===agent&&t.state==='working');assert(task,'active fixture task');
   if(workId!==task.work_id){workId=task.work_id;origin=task.prompt_id}
   const response=await fx.fixtureMcp.call('tools/call',{name,arguments:{...args,work_id:workId,origin_prompt_id:origin}},{timeoutMs:120000,rawEnvelope:true});
   if(response.error){const next=response.error.message?.match(/origin_prompt_id is `([^`]+)`/);if(next){origin=next[1];continue}throw Error(response.error.message)}
   const value=response.result??response;assert(!value.isError,JSON.stringify(value.content).slice(0,300));
   return value.structuredContent??JSON.parse(value.content.find(c=>c.type==='text').text);
  }
  throw Error('fixture turn changed repeatedly');
 };
}
// The owner's terminal: the real CLI, run by a holder script under an access grant the owner approves
// (as kernel-terminal-grant.mjs does). Each step's stdout, stderr, exit code and wall time are kept.
const holderDir=join(root,'holder'),bin=join(root,'bin');mkdirSync(holderDir);mkdirSync(bin);
writeFileSync(join(bin,'chariox'),`#!/bin/sh\nexec bun "${cli}" "$@"\n`,{mode:0o755});
const passkey=randomBytes(24).toString('hex');
const step=name=>{const f=x=>{try{return readFileSync(join(holderDir,name+'.'+x),'utf8')}catch{return null}};return{code:Number(f('rc')),stdout:f('out'),stderr:f('err'),ms:Number(f('ms'))}};
// The agent's own scratch folder, as agent_temp.rs names it: /tmp/cx-<home,host,port>/<room>/<agent>.
const sha=(...parts)=>{const h=createHash('sha256');for(const p of parts)h.update(p);return h.digest('hex')};
const portBytes=Buffer.alloc(2);portBytes.writeUInt16BE(ports[0]);
const tempRoot=join('/tmp','cx-'+sha(realpathSync(env.CHARIOX_HOME),Buffer.from([0]),'127.0.0.1',portBytes).slice(0,16));
const GiB=2**30;
const holdGiB=Number(flags.get('--reserve-gib')??5),heldGiB=Number(flags.get('--held-gib')??4),heavyGiB=Number(flags.get('--heavy-gib')??2.5);
const alloc=gib=>`/*row526-heavy*/const a=[];let n=0;const t=setInterval(()=>{for(let i=0;i<2&&n<${Math.round(gib*1024)};i++,n++)a.push(Buffer.alloc(1<<20,1));if(n>=${Math.round(gib*1024)}){clearInterval(t);setTimeout(()=>process.exit(0),1500)}},10)`;
const admissionLines=()=>{const rows=[];for(const f of readdirSync(join(root,'logs')))for(const l of readFileSync(join(root,'logs',f),'utf8').split('\n')){try{const r=JSON.parse(l);if(r.component==='process_resources.admission')rows.push({message:r.message,fields:r.fields??r})}catch{}}return rows};
let beat,reserving,tool,holder;
try{
 await start();
 const made=(await rpc({CreateSession:{workspace_id:join(root,'work'),worktree_id:join(root,'work'),alias:'held',agent_defaults:{provider:'dev-stub',account_profile:'default',model:'runtime-mcp-fixture',permission_level:'yolo'}}})).SessionCreated;
 const room=made.session.id,agentId=made.agent.id;
 const attachment=(await rpc({AttachToSession:{session_id:room,client_id:'owner-'+agentId,capability_level:'FullTerminal'}})).SessionAttached.attachment.id;
 await client.subscribeToKernelEvents(room,attachment);
 await rpc({CreateCredentialVault:{origin:{kind:'passphrase',passphrase:passkey}}});
 await rpc({UnlockCredentialVault:{passphrase:passkey,duration:{kind:'until_kernel_stops'},surface:'terminal'}});
 out.grants=0;
 client.onKernelEvent(async event=>{if(event.event!=='passkey_prompts_changed')return;for(const p of event.prompts||[])if(p.kind==='access_grant'){out.grants++;await rpc({RespondToInteraction:{session_id:p.session_id||'kernel-access',interaction_id:p.interaction_id,choice_id:'approve',passkey}}).catch(e=>out.approval_error=String(e.message))}});
 beat=setInterval(()=>{rpc({HeartbeatAttachments:{attachments:[{session_id:room,attachment_id:attachment}]}}).catch(()=>{})},3000);
 const launch=await rpc(requests.launchProviderRunsRequest([{sessionId:room,provider:'dev-stub',accountProfile:'default',model:'runtime-mcp-fixture',effort:'low',agentId,native:{nativeTui:false}}],1));
 let run=launch.ProviderRunsLaunchAccepted.provider_runs[0].provider_run;
 await until(async()=>{const r=Object.values(await rpc(requests.getProviderRunRequest(run.id)))[0];const next=r.provider_run??r;if(next.state==='Running'){run=next;return true}return false},'provider fixture running');
 await rpc(requests.submitPromptRequest(room,attachment,agentId,'go',[]));
 await until(async()=>{const s=(await rpc({GetSessionState:{session_id:room}})).SessionState;return(s.agent_work??s.session.agent_work??[]).some(t=>t.agent_id===agentId&&t.state==='working')},'fixture task working');
 tool=await caller(room,agentId,attachment,run);
 const status=id=>tool('chariox.jobs.status',{job_id:id});

 // 709: the job's TMPDIR is its agent's own folder, and it can write there.
 const ownTmp=join(tempRoot,sha(room).slice(0,12),sha(agentId).slice(0,12));
 const tmpJob=await tool('chariox.jobs.run',{command:['/bin/sh','-c','touch "$TMPDIR/written" && printf %s "$TMPDIR"'],wait_s:20});
 const printed=(tmpJob.result?.output_tail??'').trim();
 out.cells['709']={job:tmpJob.job_id,exit_code:tmpJob.result?.exit_code,job_tmpdir:printed,agent_own_tmpdir:ownTmp,kernel_tmpdir:env.TMPDIR,
  pass:tmpJob.result?.exit_code===0&&printed===ownTmp};save();

 // 526: the holder takes its grant, runs a trivial exec, then the heavy command once alone (so the
 // kernel knows its peak); after `go` it runs the heavy command again while it is held.
 writeFileSync(join(holderDir,'heavy.js'),alloc(heavyGiB));
 writeFileSync(join(holderDir,'holder.sh'),`#!/bin/bash
cd "$(dirname "$0")"
run() { local name=$1; shift; local t=$(date +%s%N); "$@" > "$name.out" 2> "$name.err"; echo $? > "$name.rc"; echo $(( ($(date +%s%N) - t) / 1000000 )) > "$name.ms"; }
run grant chariox access request --until-exit
run trivial chariox exec --timeout 60 -- /bin/echo trivial-ok
run heavy chariox exec --timeout 120 -- node "$PWD/heavy.js"
touch phase1
while [ ! -e go ]; do sleep 0.2; done
run held chariox exec --timeout 25 -- node "$PWD/heavy.js"
touch done
while [ ! -e stop ]; do sleep 0.5; done
`,{mode:0o755});
 holder=spawn('/bin/bash',[join(holderDir,'holder.sh')],{env:{...env,PATH:bin+':'+env.PATH},stdio:'ignore'});out.holder_pid=holder.pid;
 await until(async()=>existsSync(join(holderDir,'phase1')),'holder phase 1',300000);
 const grant=step('grant'),trivial=step('trivial'),first=step('heavy');
 out.cells['526']={grant,trivial,heavy_first_run:first,trivial_pass:trivial.code===0&&trivial.stdout?.trim()==='trivial-ok'&&trivial.ms<15000};save();
 assert.equal(grant.code,0,'the owner approves the holder grant: '+grant.stderr);
 assert.equal(first.code,0,'the heavy command must run once alone: '+first.stderr);

 // 779: this agent's job declares memory and sleeps (reserved, not in use); a second declared job is held.
 reserving=(await tool('chariox.jobs.run',{command:['/bin/sleep','600'],needs:{memory_gib:holdGiB},wait_s:0,timeout_s:900})).job_id;
 await until(async()=>(await status(reserving)).state==='running','reserving job running',60000);
 const held=(await tool('chariox.jobs.run',{command:['/bin/true'],needs:{memory_gib:heldGiB},wait_s:0,timeout_s:900})).job_id;
 let heldStatus;await until(async()=>{heldStatus=await status(held);out.last_held_status=heldStatus;out.last_reserving_status=await status(reserving);save();return heldStatus.state==='queued'&&!!heldStatus.next_action},'held job queued with its wait',60000);
 await delay(1500);heldStatus=await status(held);
 const list=await tool('chariox.jobs.list',{});
 const listed=(list.waiting??[]).find(w=>w.job_id===held);
 const action=heldStatus.next_action??'';
 out.cells['779']={reserving_job:reserving,held_job:held,status:heldStatus,list_waiting:list.waiting,
  pass:/^Held for memory: it needs \d+(\.\d)? GB \(its declared need\) and .+ is free\./.test(action)
   &&/available above a .+ margin|left of its .+ ceiling/.test(action)
   &&action.includes(`by this agent's job ${reserving}`)
   &&!!listed&&(listed.next_action??'').includes(`by this agent's job ${reserving}`)};save();

 // 526 (c): with the reservation still running, the same heavy command is held; the owner's exec names the hold.
 writeFileSync(join(holderDir,'go'),'');
 const observed=await observeHeldNoticeWhileWaiting({
  holderDir,
  readStep:step,
  timeoutMs:180000,
  onTick:()=>assert(child.exitCode===null&&child.signalCode===null,'kernel exited while held exec waiting'),
 });
 out.cells['526'].saw_notice_while_waiting=observed.sawNoticeWhileWaiting;
 out.cells['526'].notice_while_waiting_ms=observed.noticeWhileWaitingMs;
 out.cells['526'].held_exec=observed.heldExec;
 out.cells['526'].held_pass=observed.heldPass;
 out.cells['526'].pass=out.cells['526'].trivial_pass&&out.cells['526'].held_pass;save();

 for(const id of [held,reserving])await tool('chariox.jobs.cancel',{job_id:id}).catch(e=>out.cancel_error=String(e.message));
 reserving=undefined;
 out.admission_lines=admissionLines();
 out.passed=['709','779','526'].every(c=>out.cells[c]?.pass===true);save();
}catch(error){out.error=String(error.stack??error.message);save();throw error}
finally{
 clearInterval(beat);
 if(reserving&&tool)await tool('chariox.jobs.cancel',{job_id:reserving}).catch(()=>{});
 if(holder){writeFileSync(join(holderDir,'stop'),'');await bounded(new Promise(r=>holder.exitCode!==null||holder.signalCode!==null?r():holder.once('exit',r)),'holder exit',10000).catch(()=>{if(holder.exitCode===null&&holder.signalCode===null){assert(holder.pid>1);holder.kill('SIGKILL')}})}
 await stop();
 try{cpSync(join(root,'logs'),join(evidence,'logs'),{recursive:true})}catch{}
 rmSync(root,{recursive:true,force:true});rmSync(tempRoot,{recursive:true,force:true});
}
}

if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
 await main();
}
