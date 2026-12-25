// MP-08 / MP-10 / MP-11: desktop viewer leases use shared codecs and frame transport.
import {timestamp} from './kernel-browser-timing.mjs';
import { randomUUID } from 'node:crypto';
import { DesktopSource, desktopCaptureSize, nativeDesktopWorker } from './kernel-desktop-source.mjs';
import { DisplayStream, PortableEncoder, exactPatchLimit } from './kernel-browser-display.mjs';
import { NativeRefiner } from './kernel-browser-refiner.mjs';
import { MotionEncoder } from './kernel-browser-motion.mjs';
import { UserDomainRefusal } from './kernel-browser-refusal.mjs';
import { videoLibraryMissing } from './kernel-browser-error-label.mjs';
const settle=promise=>promise?promise.then(()=>{},()=>{}):Promise.resolve();
const H264='avc1.420033';
/** Whether this machine's Python video library loads: the one encoder of a desktop stream that is not H.264. */
async function videoLibraryLoads() {
  const encoder=new PortableEncoder();
  try{await encoder.warm();return !encoder.unavailable;}finally{await encoder.close();}
}
export class DesktopDisplay {
  constructor(host,{createSource=async(binding,policy,h264)=>new DesktopSource(binding,policy,{h264,timing:host.timing}).start(),videoLibrary=videoLibraryLoads,createProducer=(...args)=>new MotionEncoder(...args)}={}) {
    this.host=host;this.createSource=createSource;this.createProducer=createProducer;this.videoLibrary=videoLibrary;
    this.source=null;this.sourceVersion=-1;this.sourcePending=null;this.sourcePendingEpoch=-1;this.sourcePendingH264=false;this.sourceEpoch=0;this.retiring=null;this.pendingSubscribes=0;
  }
  streams(){return [...this.host.displays.values()].filter(stream=>stream.source_kind==='desktop');}
  binding(command) {
    const binding=this.host.chromium.desktop?.binding();
    if(!binding||command.surface_id!==binding.surface_id||command.generation!==binding.generation)throw new UserDomainRefusal('stale_reference');
    return binding;
  }
  // One source serves every viewer. It loads OpenH264 only for an H.264 viewer, so a source without it is replaced when the
  // first such viewer comes, and a source with it is replaced once the owner has turned H.264 off. One that is still
  // starting serves its own viewers first.
  async ensureSource(codec) {
    const off=this.host.h264===false,h264=!off&&(codec===H264||this.streams().some(stream=>stream.codec===H264));
    if(this.sourcePending&&(h264&&!this.sourcePendingH264||off&&this.sourcePendingH264))await settle(this.sourcePending);
    if(h264&&this.source?.h264===false||off&&this.source?.h264)await this.retireSource();
    if(this.source&&!this.source.closed&&this.sourceVersion===this.sourceEpoch)return this.source;
    const epoch=this.sourceEpoch;
    if(!this.sourcePending||this.sourcePendingEpoch!==epoch){
      const previous=this.sourcePending,retiring=this.retiring;
      const binding=this.host.chromium.desktop?.binding(),policy=this.host.protection;
      if(!binding)throw new UserDomainRefusal('stale_reference');
      const pending=(async()=>{
        await settle(previous);
        await settle(retiring);
        if(epoch!==this.sourceEpoch||this.host.protection!==policy||this.host.chromium.desktop?.binding()!==binding)throw new UserDomainRefusal('stale_reference');
        const stale=this.source;if(stale){this.source=null;if(!stale.closed)await stale.close();}
        const source=await this.createSource(binding,policy,h264);
        if(epoch!==this.sourceEpoch||this.host.protection!==policy||this.host.chromium.desktop?.binding()!==binding){await source.close();throw new UserDomainRefusal('stale_reference');}
        this.source=source;this.sourceVersion=epoch;return source;
      })().finally(()=>{if(this.sourcePending===pending){this.sourcePending=null;this.sourcePendingEpoch=-1;}});
      this.sourcePending=pending;this.sourcePendingEpoch=epoch;this.sourcePendingH264=h264;
    }
    return this.sourcePending;
  }
  async subscribe(command,scope) {
    const binding=this.binding(command);
    // MP-08/MP-10: the kernel's native x264 encoder serves H.264 offers first.
    const codec=nativeDesktopWorker()&&command.codecs?.includes(H264)?H264:command.codecs?.find(value=>[H264,'vp8','vp09.00.10.08'].includes(value));
    // MP-08/MP-11: only the kernel names the owner (typed client commands cannot carry it); every other audience reads the masked source.
    if(command._agent_input||![undefined,'owner'].includes(command.audience)||!codec||![1,2].includes(command.device_scale_factor)||!Number.isSafeInteger(command.bitrate)||command.bitrate<500000||command.bitrate>20000000||this.host.displays.size+this.pendingSubscribes>=8)throw new UserDomainRefusal('not_granted');
    this.pendingSubscribes++;
    let added=false;
    try{
      if(this.host.h264===false&&!await this.videoLibrary())throw Error(videoLibraryMissing);
      await this.ensureSource(codec);
      if(this.host.chromium.desktop?.binding()!==binding||codec===H264&&this.host.h264===false)throw new UserDomainRefusal('stale_reference');
      if(this.host.displays.size>=8)throw new UserDomainRefusal('not_granted');
      const capture=desktopCaptureSize(binding);
      const id='host-display-'+randomUUID();
      const stream=new DisplayStream({subscription_id:id,tab_id:binding.surface_id,desktop_generation:binding.generation,
        source_kind:'desktop',observed_by:scope,codec,bitrate:command.bitrate,device_scale_factor:command.device_scale_factor,
        css_width:capture.width/command.device_scale_factor,css_height:capture.height/command.device_scale_factor,
        dependencies:command.codecs.includes('chariox-video-dependencies-v1'),
        pngBootstrap:command.codecs.includes('png'),stripes:command.codecs.includes('chariox-stripes-v1')&&['avc1.420033','vp8'].includes(codec),relay_binary:command.codecs.includes('chariox-relay-binary-v96')},{timing:this.host.timing});
      stream.audience=command.audience??'masked';
      this.host.displays.set(id,stream);this.host.armDisplayExpiry(stream);
      added=true;
      return {generation:this.host.generation,subscription_id:id,codec,bitrate:command.bitrate,device_scale_factor:command.device_scale_factor,source:{kind:'desktop',surface_id:binding.surface_id,generation:binding.generation,width:capture.width,height:capture.height}};
    }finally{
      this.pendingSubscribes--;
      if(!added&&!this.pendingSubscribes&&this.streams().every(other=>other.parked))await this.retireSource();
    }
  }
  async request(command,scope,{signal}={}) {
    const id=command.display_subscription_id??command.subscription_id,stream=this.host.displays.get(id),binding=this.host.chromium.desktop?.binding();
    if(!stream||stream.source_kind!=='desktop'||stream.observed_by!==scope||command.generation!==this.host.generation||binding?.surface_id!==stream.tab_id||binding.generation!==stream.desktop_generation||stream.expires<Date.now())throw new UserDomainRefusal('not_granted');
    if(command.op==='unsubscribe'){await this.remove(stream);return {generation:this.host.generation,unsubscribed:true};}
    if(stream.suspended)throw new UserDomainRefusal('stale_reference');
    stream.lastCreditAt=Date.now();
    stream.expires=Date.now()+60000;this.host.armDisplayExpiry(stream);
    if(command.op==='display_attach')return {generation:this.host.generation,attached:true};
    if(command.op!=='screenshot'||!stream.acceptsCredit(command.after_sequence))throw new UserDomainRefusal('stale_reference');
    // A capture means someone watches: the source below must not run for a parked stream.
    stream.park(false,true);
    const policy=this.host.protection,source=await this.ensureSource(stream.codec),feed=stream.audience==='owner'?source.ownerFeed():source;
    const lifetimeValid=()=>this.host.protection===policy&&source.valid()&&this.host.displays.get(stream.subscription_id)===stream&&this.host.chromium.desktop?.binding()===binding;
    if(!stream.producer){stream.producer=this.createProducer(feed,stream.encoder,{codec:stream.codec,bitrate:stream.bitrate,independent:!stream.dependencies,stripes:stream.stripes,bootstrapExact:stream.pngBootstrap,valid:lifetimeValid,timing:this.host.timing});}
    const valid=()=>!signal?.aborted&&lifetimeValid();
    // MP-08/MP-10: a protocol 475 push credit may ask for a key and waits
    // briefly for the next frame (the kernel pump paces the stream).
    if(command.push?.reset)stream.resetForDelivery();
    stream.producer.feedback(command.push?(command.push.congested?8:0):Math.max(0,stream.sequence-command.after_sequence));
    const waiting=timestamp();
    await stream.producer.waitReady(command.push?100:20,signal);
    this.host.timing.event?.('desktop_producer_wait',{at:waiting,viewer:stream.timingViewer??0,delivery:stream.timingDelivery??0});
    if(!valid()){
      // A protection change retires the source under a credit in flight: the viewer's stream stays and it polls again over the new source.
      if(!signal?.aborted&&this.host.displays.get(stream.subscription_id)===stream&&this.host.chromium.desktop?.binding()===binding)return {generation:this.host.generation,frame_sent:false,display_frame:null};
      throw new UserDomainRefusal('not_granted');
    }
    const encoded=stream.producer.take(),sample=encoded??this.refine(stream,feed,policy,lifetimeValid);
    if(!sample)return {generation:this.host.generation,frame_sent:false,display_frame:null};
    // A newer published sample abandons a link-paced repair batch (motion first).
    const published=feed.sample(),current=encoded?valid:()=>valid()&&feed.sample()===published;
    // MP-08/MP-10: the shared kernel ACK pump bounds pushed bytes. Legacy
    // display credits keep the stream's byte pacing, as Browser does.
    const building=timestamp();
    const frame=await stream.frame({...sample,generation:this.host.generation,push_delivery:Boolean(command.push)},binding.generation,command.after_sequence,async()=>current(),current);
    this.host.timing.event?.('desktop_frame_build',{at:building,viewer:stream.timingViewer??0,delivery:stream.timingDelivery??0,sent:frame?1:0});
    if(frame&&frame.sequence===1)this.host.timing.event?.('desktop_delivery_first_frame',{at:stream.timingDeliveryStarted??building,viewer:stream.timingViewer??0,delivery:stream.timingDelivery??0,sequence:frame.sequence});
    if(frame)this.host.timing.event?.('desktop_frame_out',{at:sample.captured_ms??sample.raw?.captured_ms,viewer:stream.timingViewer??0,delivery:stream.timingDelivery??0,sequence:frame.sequence,serial:sample.serial,captured_ms:sample.captured_ms??sample.raw?.captured_ms,published_ms:sample.published_ms,encoded_ms:sample.encoded_ms});
    return {generation:this.host.generation,frame_sent:frame!==null,display_frame:frame};
  }
  // MP-08/MP-10: a quiet lossy desktop settles to exact repair tiles of the
  // same published (already protected) sample; motion frames stay video.
  refine(stream,source,policy,valid) {
    const sample=source.sample();
    if(!sample?.raw?.nativeExact||!stream.previous||(stream.exact&&!stream.repair))return null;
    // MP-08/MP-10: keep repairs out of the first second after input, but
    // allow a quiet field to settle between caret changes. Every repair
    // remains bound to the current protected sample; motion abandons it.
    const quietNativeMs=150;
    stream.refiner??=new NativeRefiner(binding=>binding.sample,{quietNativeMs,timing:this.host.timing});
    const binding={source,document:stream.desktop_generation,policy,epoch:0,serial:sample.serial,native:true,sample,
      repairLimit:exactPatchLimit(stream.bitrate),encoder:stream.encoder.nativeSession,nativeDelivered:stream.encoder.nativeDeliveredRevision};
    const changedAt=Math.max(source.changedAt??-Infinity,(this.inputAt??-Infinity)+1000-quietNativeMs);
    const exact=stream.refiner.request(binding,changedAt,()=>valid()&&source.sample()===sample);
    return exact&&{...exact,generation:this.host.generation};
  }
  // Nobody watching means nothing reads the screen: the shared source stops with its last watched viewer and the
  // next capture starts it again.
  async park(stream,parked) {
    stream.park(parked,true);
    if(parked&&!this.pendingSubscribes&&this.streams().every(other=>other.parked))await this.retireSource();
  }
  async remove(stream) {
    this.host.displays.delete(stream.subscription_id);await stream.close();
    if(!this.pendingSubscribes&&this.streams().every(other=>other.parked))await this.retireSource();
  }
  async retireSource() {
    const epoch=++this.sourceEpoch;
    const oldSource=this.source&&this.sourceVersion<epoch?this.source:null;
    if(oldSource)this.source=null;
    const prevRetire=this.retiring;
    const pending=this.sourcePending&&this.sourcePendingEpoch<epoch?this.sourcePending:null;
    const run=(async()=>{
      await settle(prevRetire);
      await settle(pending);
      for(const stream of this.streams()){await stream.producer?.close();stream.producer=null;stream.invalidate();}
      await oldSource?.close();
    })().finally(()=>{if(this.retiring===run)this.retiring=null;});
    this.retiring=run;
    await run;
  }
  async retire(observer){for(const stream of this.streams())if(stream.observed_by===observer)await this.remove(stream);}
  async close(){for(const stream of this.streams())await this.remove(stream);await this.retireSource();}
  wake(){this.inputAt=performance.now();this.source?.wake();}
}
