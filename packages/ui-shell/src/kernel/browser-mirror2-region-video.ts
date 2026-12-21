// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {browserDisplayTiming} from '@chariox/kernel-transport/browser-room-display-timing'
import type {Mirror2RegionPresentation} from './browser-mirror2-regions.js'

// protected pixels only. One write and one newest pending
// frame; the mirror keeps its script-free sandbox and ordinary input owner.
export function regionVideoWriter(paint: HTMLCanvasElement, video: HTMLVideoElement, driver: HTMLCanvasElement, failed: () => void) {
  const api=paint.ownerDocument.defaultView as unknown as {
    VideoFrame?: new(source: CanvasImageSource, options: {timestamp:number})=>VideoFrame
    MediaStreamTrackGenerator?: new(options:{kind:'video'})=>MediaStreamTrack&{writable:WritableStream<VideoFrame>}
    MediaStream: typeof MediaStream
  }
  if(!api?.VideoFrame||!api.MediaStreamTrackGenerator)return null
  const track=new api.MediaStreamTrackGenerator({kind:'video'}),writer=track.writable.getWriter()
  const Frame=api.VideoFrame,stream=new api.MediaStream([track])
  type Item={image:VideoFrame;presentation?:Mirror2RegionPresentation;timestamp:number;bootstrap:number;due?:number}
  let closed=false,writing=false,started=false,pending:Item|undefined,lastTimestamp=0,callback:number|undefined,bootstrapTimer:ReturnType<typeof setTimeout>|undefined
  const jobs=new Map<number,Mirror2RegionPresentation&{writtenAt?:number;bootstrap:number}>()
  const now=()=>performance.timeOrigin+performance.now()
  const tick=(_at:number,metadata:VideoFrameCallbackMetadata)=>{
    if(closed)return
    const stamp=Math.round(metadata.mediaTime*1e6),job=jobs.get(stamp)
    for(const key of jobs.keys())if(key<=stamp)jobs.delete(key)
    const origin=video.ownerDocument.defaultView?.performance?.timeOrigin
    if(Number.isFinite(origin)){
      const committedAt=origin!+metadata.presentationTime
      // Chromium can restamp the initial track frame. Never guess its sequence.
      browserDisplayTiming(driver,job?'client_region_present':'client_region_present_unmatched',job?.decodedAt??job?.receivedAt??committedAt,
        {...job,committedAt,mediaTimestamp:stamp,expectedDisplayAt:origin!+metadata.expectedDisplayTime,presentedFrames:metadata.presentedFrames})
    }
    callback=video.requestVideoFrameCallback(tick)
  }
  const write=async(item:Item)=>{
    writing=true
    const job:(Mirror2RegionPresentation&{writtenAt?:number;bootstrap:number})|undefined=item.presentation?{...item.presentation,bootstrap:item.bootstrap}:undefined
    if(job){jobs.set(item.timestamp,job);while(jobs.size>32)jobs.delete(jobs.keys().next().value!)}
    try {await writer.write(item.image);if(job)job.writtenAt=now()}
    catch {if(!closed)failed()}
    finally {item.image.close();writing=false;drain()}
  }
  const timestamp=()=>lastTimestamp=Math.max(lastTimestamp+1,Math.round(performance.now()*1000))
  const drain=()=>{
    if(closed||writing||!pending)return
    const wait=(pending.due??0)-performance.now()
    if(wait>0){bootstrapTimer??=setTimeout(()=>{bootstrapTimer=undefined;drain()},Math.ceil(wait));return}
    const item=pending;pending=undefined
    if(item.bootstrap){
      const old=item.image
      try{item.timestamp=timestamp();item.image=new Frame(old,{timestamp:item.timestamp})}
      catch{old.close();if(!closed)failed();return}
      old.close()
    }
    void write(item)
  }
  return {
    stream,
    present(presentation?:Mirror2RegionPresentation,frameSource:CanvasImageSource=paint){
      if(closed)return
      const offer=(bootstrap:number)=>{
        const stamp=timestamp()
        let image:VideoFrame
        try{image=new Frame(frameSource,{timestamp:stamp})}
        catch{if(!closed)failed();return false}
        const item={image,timestamp:stamp,presentation,bootstrap,...(bootstrap?{due:performance.now()+34}:{})}
        if(writing||bootstrap){
          if(!bootstrap){clearTimeout(bootstrapTimer);bootstrapTimer=undefined}
          pending?.image.close();pending=item;drain()
        }
        else{clearTimeout(bootstrapTimer);bootstrapTimer=undefined;pending?.image.close();pending=undefined;void write(item)}
        return true
      }
      const first=!started;started=true
      // srcObject resets callback registrations: arm after the surface attaches it.
      if(first&&video.requestVideoFrameCallback)callback=video.requestVideoFrameCallback(tick)
      if(!offer(0))return
      // Allow the visible video to attach before the one sparse-track retry.
      // This is not another source packet/FPS; newer real frames replace it.
      if(first&&!closed)offer(1)
    },
    close(){
      if(closed)return;closed=true;clearTimeout(bootstrapTimer);bootstrapTimer=undefined;pending?.image.close();pending=undefined;jobs.clear()
      if(callback!==undefined)video.cancelVideoFrameCallback(callback)
      void writer.abort().catch(()=>{});track.stop()
    },
  }
}
