// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"

type Size={width:number;height:number}
export interface BrowserResizeCache {
  generation: number
  last?: string
  done?: { key: string; width: number; height: number }
}
// A failed resize goes again after these pauses. A view opened while the kernel browser was starting got
// `browser_unavailable` for its one resize, and the browser then kept its own size: the kernel refused every region
// still of the viewer (black canvases, missing videos and banners) for as long as the view lived.
const RETRY_PAUSES_MS=[500,1000,2000,4000,8000,8000]
// one request per animation frame, one in flight, newest size wins.
// A differing acknowledgement or a spent retry is final until the view wants another size; a retired view sends nothing.
export class BrowserResize {
  private pending:Size|undefined
  private flight:{key:string;activation:number}|undefined
  private activation=0
  private last:string|undefined
  private desired:string|undefined
  private refused:string|undefined
  private frame:number|undefined
  private retry:number|undefined
  private retries=0
  private closed=false
  private done:{key:string;width:number;height:number}|undefined
  /** The page the kernel applied for this wanted size, when it answered one; another wanted size has none yet. */
  applied(size:Size):Size|undefined{if(!Number.isFinite(size.width)||!Number.isFinite(size.height)||size.width<2||size.height<2)return undefined;const d=this.done??this.sharedMatch()?.done;return d&&d.key===`${Math.floor(size.width/2)*2}x${Math.floor(size.height/2)*2}`?{width:d.width,height:d.height}:undefined}
  /** `outcome(false, error, true)`: the request failed and the same size goes again. `current`: the surfaces of one
   *  Tab share the kernel's window, so a retry goes only while its surface is the current one; reconcile re-applies it. */
  constructor(private client:UserAppKernelClient,private binding:{tab_id:string;generation:number},private clock:Pick<Window,"requestAnimationFrame"|"cancelAnimationFrame"|"setTimeout"|"clearTimeout">,private outcome:(ok:boolean,error?:unknown,retrying?:boolean)=>void,private current:()=>boolean,private shared?:BrowserResizeCache){}
  private sharedMatch(){return this.shared&&this.shared.generation===this.binding.generation?this.shared:undefined}
  request(size:Size){
    if(!this.isCurrent())return
    if(!Number.isFinite(size.width)||!Number.isFinite(size.height)||size.width<2||size.height<2){this.pending=undefined;return}
    size={width:Math.floor(size.width/2)*2,height:Math.floor(size.height/2)*2}
    const key=`${size.width}x${size.height}`
    if(key!==this.desired){this.refused=undefined;this.desired=key;this.retries=0;this.cancelRetry()}
    const last=this.last??this.sharedMatch()?.last
    if(key===this.flight?.key&&this.flight.activation===this.activation||!this.flight&&key===last){this.pending=undefined;return}
    // A refused size waits for another size or reconcile; a size waiting for its retry waits for the pause.
    if(key===this.refused||this.retry!==undefined)return
    this.refused=undefined;this.pending=size;this.schedule()
  }
  get busy():boolean{return Boolean(this.flight||this.pending||this.frame!==undefined||this.retry!==undefined)}
  /** Clears cached applied size when the live viewport proves the kernel is at another size. */
  invalidate(){this.last=undefined;this.done=undefined;const shared=this.sharedMatch();if(shared){shared.last=undefined;shared.done=undefined}}
  /** A surface that becomes current applies its wanted size again, also after an earlier refusal. */
  reconcile(size:Size){this.refused=undefined;this.desired=undefined;this.request(size)}
  private isCurrent(){return !this.closed&&this.current()}
  private schedule(){if(this.isCurrent()&&!this.flight&&this.pending&&this.frame===undefined)this.frame=this.clock.requestAnimationFrame(()=>{this.frame=undefined;void this.flush()})}
  private async flush(){
    const size=this.pending;this.pending=undefined
    if(!this.isCurrent()||this.flight||!size)return
    const flight={key:`${size.width}x${size.height}`,activation:this.activation}
    this.flight=flight;this.cancelRetry()
    let acknowledged=false
    try{
      const reply=await this.client.send<{KernelBrowser?:{result?:Size};Error?:{code:string;message:string}}>({KernelBrowser:{command:{op:"resize",...this.binding,...size}}},{timeoutMs:10_000,retryOnTimeout:false})
      if(reply.Error)throw new BrowserKernelRequestError(reply.Error)
      acknowledged=true
      // BH: a kernel whose page bound is below the asked size applies a page of the same shape inside it and says so.
      const result=reply.KernelBrowser?.result
      if(!result||!Number.isSafeInteger(result.width)||!Number.isSafeInteger(result.height)||result.width<1||result.height<1||result.width>size.width||result.height>size.height)throw Error("resize acknowledgement differed")
      if(this.isCurrent()&&flight.activation===this.activation){this.last=flight.key;this.done={key:flight.key,width:result.width,height:result.height};if(this.shared){this.shared.generation=this.binding.generation;this.shared.last=this.last;this.shared.done=this.done}this.retries=0;this.outcome(true)}
    }catch(error){
      if(!this.isCurrent()||flight.activation!==this.activation||flight.key!==this.desired)return
      const pause=!acknowledged?RETRY_PAUSES_MS[this.retries]:undefined
      if(pause===undefined){this.refused=flight.key;this.retries=0;this.outcome(false,error)}
      else{
        this.retries++
        this.retry=this.clock.setTimeout(()=>{this.retry=undefined;if(this.isCurrent()&&flight.activation===this.activation&&!this.pending&&flight.key===this.desired){this.pending=size;this.schedule()}},pause)
        this.outcome(false,error,true)
      }
    }
    finally{if(this.flight===flight){this.flight=undefined;this.schedule()}}
  }
  private cancelRetry(){if(this.retry!==undefined)this.clock.clearTimeout(this.retry);this.retry=undefined}
  deactivate(){
    const hadFlight=this.flight!==undefined
    this.activation++
    this.flight=undefined
    this.pending=undefined;this.last=undefined;this.done=undefined;this.desired=undefined;this.refused=undefined;this.retries=0
    if(hadFlight){const shared=this.sharedMatch();if(shared){shared.last=undefined;shared.done=undefined}}
    this.cancelRetry()
    if(this.frame!==undefined)this.clock.cancelAnimationFrame(this.frame)
    this.frame=undefined
  }
  close(){this.closed=true;this.deactivate()}
}
