// MP-08 / MP-11: warm, bounded physical-key channel. One message per event.
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import readline from 'node:readline';
import { processIdentity, settleOwned } from './linux-owned-process.mjs';
const helper=fileURLToPath(new URL('./native-computer.py',import.meta.url));
// MP-08/MP-10/MP-11: only fixed startup diagnostics leave this private helper.
export function nativeKeyboardStartupFailure(stderr='') {
  const modules=new Map([['PIL','Pillow'],['Xlib','Xlib']]);
  const text=typeof stderr==='string'?stderr:'';
  const missing=/^ModuleNotFoundError: No module named '([^'\n]+)'$/m.exec(text)?.[1];
  return Object.assign(new Error('MP-08: physical key channel unavailable'+(modules.has(missing)?' ('+modules.get(missing)+' missing)':'')),modules.has(missing)?{code:'NATIVE_DEPENDENCY_MISSING'}:{});
}
export class NativeKeyboardChannel {
  constructor(environment){this.environment=environment;this.child=null;this.pending=new Map();this.sequence=0;this.closing=null;this.starting=null;this.lines=null;}
  spawnChild(){return spawn('/usr/bin/python3',[helper,'--keyboard-channel'],{env:this.environment,stdio:['pipe','pipe','pipe']});}
  resolveIdentity(pid){return processIdentity(pid);}
  async start(){
    while(this.closing||this.starting){
      if(this.closing)await this.closing;
      if(this.starting)await this.starting;
    }
    if(this.child)return;
    const starting=(async()=>{
      const child=this.spawnChild();
      child.on('error',()=>{});child.stdin.on('error',()=>{});
      this.child=child;
      let startupStderr='';
      const collect=chunk=>{if(startupStderr.length<8192)startupStderr+=chunk.toString('utf8').slice(0,8192-startupStderr.length);};
      child.stderr.on('data',collect);
      const ready=new Promise((resolve,reject)=>{this.ready={resolve,reject};});
      ready.catch(()=>{});
      const lines=readline.createInterface({input:child.stdout});
      this.lines=lines;
      lines.on('line',line=>{
        if(line.length>4096){void this.close();return;}
        let reply;try{reply=JSON.parse(line);}catch{void this.close();return;}
        if(!reply||typeof reply!=='object'||Array.isArray(reply)){void this.close();return;}
        if(reply.ready){child.stderr.off('data',collect);child.stderr.resume();startupStderr='';this.ready?.resolve();this.ready=null;return;}
        const call=this.pending.get(reply.id);
        if(call){this.pending.delete(reply.id);reply.ok?call.resolve(reply.result):call.reject(new Error('MP-08: physical key channel refused input'));}
      });
      const ended=()=>{
        if(this.child!==child){lines.close();return;}
        this.ready?.reject(nativeKeyboardStartupFailure(startupStderr));startupStderr='';this.ready=null;
        for(const call of this.pending.values())call.reject(new Error('MP-08: physical key channel ended'));
        this.pending.clear();this.child=null;if(this.lines===lines)this.lines=null;lines.close();
      };
      child.once('close',ended);child.once('error',ended);
      const identity=await this.resolveIdentity(child.pid);
      if(this.child!==child){await ready;return;}
      this.identity=identity;
      if(!this.identity){await this.close();throw new Error('MP-11: physical key process ownership unavailable');}
      const timeout=setTimeout(()=>{this.ready?.reject(new Error('MP-08: physical key readiness timeout'));void this.close();},5000);
      try{await ready;}finally{clearTimeout(timeout);}
    })();
    this.starting=starting;
    try{await starting;}finally{if(this.starting===starting)this.starting=null;}
  }
  async send(request,signal){
    if(signal?.aborted)throw Object.assign(new Error('MP-11: physical key cancelled'),{code:'browser_action_cancelled'});
    if(!request||typeof request!=='object'||Array.isArray(request))throw new Error('MP-08: physical key channel refused input');
    await this.start();
    if(signal?.aborted)throw Object.assign(new Error('MP-11: physical key cancelled'),{code:'browser_action_cancelled'});
    const child=this.child;
    if(!child?.stdin)throw new Error('MP-08: physical key channel closed');
    if(this.pending.size>=16)throw new Error('MP-08: physical key channel busy');
    const text=request.input?.kind==='text'&&typeof request.input.text==='string'?request.input.text:'';
    const textMs=(/[^\x00-\x7f]/.test(text)?80:40)*[...text].length;
    const id=++this.sequence;
    let abort;
    const response=new Promise((resolve,reject)=>{
      abort=()=>{this.pending.delete(id);void this.close();reject(Object.assign(new Error('MP-11: physical key cancelled'),{code:'browser_action_cancelled'}));};
      this.pending.set(id,{resolve,reject});
      try{
        child.stdin.write(JSON.stringify({...request,id})+'\n');
      }catch(error){
        this.pending.delete(id);
        reject(error);
      }
    });
    signal?.addEventListener('abort',abort,{once:true});
    // MP-08/MP-10/MP-11: committed text is bounded to 128 characters by
    // the adapter/helper. Unicode can pay both 40 ms mapping settlement and
    // 40 ms delivery pacing per character, still within the 20 s native RPC.
    const timeout=setTimeout(abort,Math.min(14000,2000+textMs));
    try{return await response;}finally{clearTimeout(timeout);signal?.removeEventListener('abort',abort);}
  }
  async close(){
    if(this.closing)return this.closing;
    const child=this.child,identity=this.identity,lines=this.lines;
    if(!child)return;
    this.child=null;this.identity=null;this.lines=null;
    lines?.close();
    this.ready?.reject(new Error('MP-08: physical key channel closed'));this.ready=null;
    for(const call of this.pending.values())call.reject(new Error('MP-08: physical key channel closed'));
    this.pending.clear();
    this.closing=settleOwned([{child,identity}]);
    try{await this.closing;}finally{this.closing=null;}
  }
}
