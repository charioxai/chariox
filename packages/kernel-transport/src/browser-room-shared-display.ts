// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Room presentation on the shared producer/ACK/resumption path.
// Pointer, keyboard and takeover stay in the existing Room action ledger.
import {roomDisplayTiming} from "./browser-room-display-timing.js"
import type { RoomSharedDisplayBinding } from "./room-display-types.js"
import type {UserAppKernelClient} from "./app-client.js"
import type {BrowserRoomDisplaySessionOptions, BrowserRoomDisplaySession} from "./browser-room-display-client.js"
type Hint={subscription_id:string;generation:number;targetKey:string;desktop:boolean;device_scale_factor:number;expiresAt:number}
type Display={start():void;close(options?:{preserveFrame?:boolean}):Promise<void>;readonly error:unknown}
type Module={attachBrowserDisplay(canvas:HTMLCanvasElement,transport:object,target:object,options:object):Promise<Display>}
declare const __CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__:string
let presenterImportFailures=0
async function loadSharedDisplayPresenter(canvas:HTMLCanvasElement):Promise<Module>{
 const url=new URL(__CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__,canvas.ownerDocument.location.href)
 // Chromium caches failed module fetches for this page. A person's retry needs a new URL.
 if(presenterImportFailures)url.searchParams.set("retry",String(presenterImportFailures))
 try{return await import(url.href) as Module}
 catch(error){presenterImportFailures++;throw error}
}
export function connectRoomSharedDisplay(options:BrowserRoomDisplaySessionOptions,loadPresenter?:()=>Promise<Module>):BrowserRoomDisplaySession {
 const binding=options.endpoint.sharedDisplay
 if(!binding||!options.sharedClient)throw Error("Room shared display client unavailable")
 let retryableStartup=false
 let closed=false,recovering=false,initial=true,display:Display|undefined,hint:Hint|null=null,release:(()=>Promise<void>)|undefined,off:(()=>void)|undefined
 let recoveredDelivery:{id:string;activate:()=>Promise<void>}|undefined
 let client:UserAppKernelClient,checking:ReturnType<typeof setInterval>|undefined,running:Promise<void>=Promise.resolve()
 let closing:Promise<void>|undefined,ownsAdmitted=true,admittedRetirement:Promise<unknown>|undefined
 // The host already admitted this exact subscription, before a presenter or delivery handle exists.
 const retireAdmitted=()=>admittedRetirement??=(async()=>{
  client??=await options.sharedClient!()
  return client.send({KernelBrowser:{command:{op:"unsubscribe",subscription_id:binding.subscription_id,generation:binding.generation}}})
 })().catch(error=>{admittedRetirement=undefined;throw error})
 const stopListening=()=>{off?.();off=undefined;if(checking)clearInterval(checking);checking=undefined}
 let lastStatus="",lastMessage="",lastRetry=""
 const state=(status:"connecting"|"connected"|"error"|"disconnected",message:string,retry:"none"|"fresh_endpoint"="none")=>{
  if(closed||(status===lastStatus&&message===lastMessage&&retry===lastRetry))return
  lastStatus=status;lastMessage=message;lastRetry=retry
  options.onState({status,message,retry})
 }
 const start=async()=>{
  if(closed)return
  if((client.localDaemonProtocolVersion??0)<525||!client.onKernelEvent||!client.registerBrowserDisplay)throw Error("Room shared display requires protocol 525")
  retryableStartup=true
  const module=loadPresenter?await loadPresenter():await loadSharedDisplayPresenter(options.canvas)
  if(closed)return
  const next=await module.attachBrowserDisplay(options.canvas,{
   kernelProtocolVersion:client.localDaemonProtocolVersion,kernelCapabilities:client.localDaemonCapabilities??[],relayProtocolVersion:96,displayEventEncoding:"CXD1",
   request:async(request:{KernelBrowser:{command:{op:string;subscription_id?:string;generation?:number}}})=>{
    const op=request.KernelBrowser.command.op
    if(op==="unsubscribe"&&request.KernelBrowser.command.subscription_id===binding.subscription_id&&request.KernelBrowser.command.generation===binding.generation)return retireAdmitted()
    if(op==="display_resume"&&(client.localDaemonProtocolVersion??0)>=535&&client.resumeBrowserDisplay){
     const command=request.KernelBrowser.command
     const recovered=await client.resumeBrowserDisplay(command.subscription_id!,command.generation!,{peerPublicKey:options.endpoint.peerPublicKey})
     release=recovered.release;recoveredDelivery={id:String(recovered.binding.subscription_id),activate:recovered.activate}
     return {KernelBrowser:{result:recovered.binding}}
    }
    if(op==="computer"&&initial){initial=false;return {KernelBrowser:{result:binding}}}
    // A lost delivery already has its shared 5 s hint. Never wait for the old
    // socket's suspend/unsubscribe reply before resuming on the new connection.
    if(recovering&&op==="display_suspend")return {KernelBrowser:{result:{suspended:true}}}
    if(closed&&op!=="unsubscribe")throw Error("Room display closed")
    return client.send(request,{timeoutMs:8000,retryOnTimeout:false})
   },
   onEvent:client.onKernelEvent.bind(client),
   subscribeDisplay:async(value:{subscription_id:string;generation:number})=>{if(recoveredDelivery?.id===value.subscription_id){const activate=recoveredDelivery.activate;recoveredDelivery=undefined;await activate();return}release=await client.registerBrowserDisplay!(value.subscription_id,value.generation,{peerPublicKey:options.endpoint.peerPublicKey,requireResumeAfterDisconnect:true})},
   unsubscribeDisplay:async()=>{const previous=release;release=undefined;if(recovering)void previous?.().catch(()=>{});else await previous?.()},
  },{surface_id:binding.source.surface_id,generation:binding.source.generation},{
   onTiming:(stage:string,started:number,metadata?:Record<string,unknown>)=>roomDisplayTiming(options.canvas,stage,started,metadata),
   desktop:true,codec:binding.codec,deviceScaleFactor:binding.device_scale_factor,bitrate:binding.bitrate,resumeHint:hint,
   onResumeHint:(value:Hint|null)=>{hint=value},
   onPresented:(frame:{width:number;height:number;sequence:number;subscription_id:string;kind:string;codec?:string})=>{
    if(closed)return
    const dataset=options.canvas.dataset
    if(dataset.displayStreamId!==frame.subscription_id)dataset.displayStreamId=frame.subscription_id
    dataset.displaySequence=String(frame.sequence)
    if(dataset.displayKind!==frame.kind)dataset.displayKind=frame.kind
    if(dataset.paintMode!=="video")dataset.paintMode="video"
    options.onFrame?.({width:frame.width,height:frame.height});state("connected","Room display connected")
   },
  })
  if(closed){await next.close();return}
  ownsAdmitted=false;display=next;recovering=false;display.start();retryableStartup=false
 }
 const resume=()=>{
  if(closed||recovering)return
  recovering=true;state("connecting","Reconnecting to Room display")
  const previous=display;display=undefined
  // A refused or expired resume needs a fresh kernel-admitted endpoint (the View store retries it with backoff).
  running=running.then(async()=>{await previous?.close({preserveFrame:true});if(closed)return;if(!hint||hint.expiresAt<=performance.now())throw Error("Room display resume window expired");await start()}).catch(error=>fail(error,true))
 }
 const fail=async(error:unknown,resuming=false)=>{if(checking)clearInterval(checking);checking=undefined;const previous=release;release=undefined;recoveredDelivery=undefined;void previous?.().catch(()=>{})
  let message=error instanceof Error?error.message:"Room display failed"
  if(ownsAdmitted)try{await retireAdmitted()}catch(cleanup){message=cleanup instanceof Error?cleanup.message:"Room display cleanup is pending";console.error("Room display cleanup pending; retaining its admitted endpoint",cleanup)}
  if(resuming)state("disconnected",message,"fresh_endpoint");else state("error",message,retryableStartup?"fresh_endpoint":"none")}
 state("connecting","Connecting to Room display")
 running=options.sharedClient().then(async value=>{
  if(closed)return
  client=value
  off=client.onKernelEvent?.(event=>{if(event.event==="display_transport_lost")resume()})
  await start()
  if(closed)return
  checking=setInterval(()=>{if(display?.error)resume()},50)
 }).catch(fail)
 return {close:()=>closing??=(async()=>{
  closed=true;stopListening()
  try {if(ownsAdmitted)await retireAdmitted();await running;await display?.close()}
  finally {stopListening();options.onState({status:"closed",message:"Room display closed",retry:"none"})}
 })().catch(error=>{closing=undefined;throw error})}
}
