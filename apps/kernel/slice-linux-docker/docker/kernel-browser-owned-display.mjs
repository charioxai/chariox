// MD-DISPLAY-02/04: private kernel-created X server capability, never DISPLAY adoption.
import {spawn} from 'node:child_process';
import {randomBytes} from 'node:crypto';
import {writeFile,unlink} from 'node:fs/promises';
import path from 'node:path';
import { ownsDesktopDisplay } from './linux-owned-desktop.mjs';
const owned=new WeakSet();
export const ownsDisplay=d=>ownsDesktopDisplay(d)||(owned.has(d)&&Number.isSafeInteger(d.child?.pid)&&d.child.pid>1&&d.child.exitCode===null&&d.child.signalCode===null);
export class OwnedDisplay {
 constructor(root){this.root=root;this.child=null;this.auth=null;this.closing=null;}
 async start(){
  if(ownsDisplay(this))return this.environment;
  const auth=path.join(this.root,'display.xauth');this.auth=auth;
  const field=b=>{const n=Buffer.alloc(2);n.writeUInt16BE(b.length);return Buffer.concat([n,b])};
  // FamilyWild entry; cookie file and isolated Unix socket stay private to this kernel.
  await writeFile(auth,Buffer.concat([Buffer.from([255,255]),field(Buffer.alloc(0)),field(Buffer.alloc(0)),field(Buffer.from('MIT-MAGIC-COOKIE-1')),field(randomBytes(16))]),{mode:0o600});
  const child=spawn('/usr/bin/Xvfb',['-displayfd','3','-screen','0','2560x2816x24','-nolisten','tcp','-auth',auth],{stdio:['ignore','ignore','ignore','pipe']});this.child=child;
  const pipe=child.stdio[3];
  try{
   const display=await new Promise((resolve,reject)=>{
    let text='',settled=false;
    const finish=(error,value)=>{
     if(settled)return;
     settled=true;
     clearTimeout(timer);
     pipe?.off?.('data',onData);
     pipe?.off?.('end',onFail);
     pipe?.off?.('error',onFail);
     child.off('exit',onFail);
     child.off('error',onFail);
     error?reject(error):resolve(value);
    };
    const onFail=()=>finish(Error('MD-DISPLAY: owned X server unavailable'));
    const onData=chunk=>{
     if(text.length<64)text+=chunk.toString().slice(0,64-text.length);
     if(/^\d+\n$/.test(text)&&Number(text)<65536)finish(null,text.trim());
    };
    const timer=setTimeout(()=>finish(Error('MD-DISPLAY: owned X server readiness timeout')),2000);
    if(child.exitCode!==null||child.signalCode!==null){onFail();return;}
    pipe?.on?.('data',onData);
    pipe?.once?.('end',onFail);
    pipe?.once?.('error',onFail);
    child.once('exit',onFail);
    child.once('error',onFail);
   });
   pipe?.destroy?.();
   this.environment={DISPLAY:':'+display,XAUTHORITY:auth};
   owned.add(this);
   return this.environment;
  }catch(error){pipe?.destroy?.();await this.close();throw error}
 }
 close(){
  if(this.closing)return this.closing;
  const run=(async()=>{
   owned.delete(this);
   const child=this.child;this.child=null;
   const auth=this.auth;this.auth=null;
   try{
    if(child?.pid!==undefined){
     if(!Number.isSafeInteger(child.pid)||child.pid<=1)throw Error('MD-DISPLAY: unsafe X server PID');
     const exited=()=>child.exitCode!==null||child.signalCode!==null;
     const waitExit=ms=>exited()?Promise.resolve(true):new Promise(resolve=>{
      let settled=false;
      const done=()=>{if(settled)return;settled=true;clearTimeout(timer);child.off?.('exit',done);child.off?.('error',done);resolve(exited());};
      const timer=setTimeout(done,ms);
      child.once?.('exit',done);
      child.once?.('error',done);
     });
     const tryKill=signal=>{
      try{child.kill(signal);return true;}catch(error){if(error?.code==='ESRCH')return false;throw error;}
     };
     let gone=false;
     if(!exited()){if(tryKill('SIGTERM'))await waitExit(1000);else gone=true;}
     if(!gone&&!exited()){if(tryKill('SIGKILL'))await waitExit(1000);}
     child.stdio?.[3]?.destroy?.();
    }
   }finally{
    if(auth)await unlink(auth).catch(e=>{if(e.code!=='ENOENT')throw e});
   }
  })();
  this.closing=run;
  run.finally(()=>{if(this.closing===run)this.closing=null;}).catch(()=>{});
  return run;
 }
}
