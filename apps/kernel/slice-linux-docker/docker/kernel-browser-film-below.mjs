// Row 1363: the film below the page. On a phone whose own screen shows the Browser, one page region's pictures go from
// the native worker straight to that screen, below the page, which shows them through a hole of an agreed colour. The
// encoded stream of that region rests meanwhile. The kernel names the screen; a client only names the hole's place.
//
// The worker shows the film only while this side keeps permitting it, and never again under a generation that a
// retiring event ended: every rule of a direct lease holds for it. Whatever ends the film wakes the stream, whose next
// picture tells the page to close its hole.
import {UserDomainRefusal} from './kernel-browser-refusal.mjs';
import {timestamp} from './kernel-browser-timing.mjs';

const RENEW_MS=100,PERMISSION_MS=300,CHECK_MS=200,VERIFIED_MS=400,FIRST_PICTURE_MS=500;
// A busy machine answers a check late. That alone is no reason to take the film away, which leaves the page's open hole
// dark: without a fresh check the film gets no permission, so its last picture stands still, and only then it ends.
const LATE_MS=700;
// After the page asked for its own pictures back the film stays until the page shows them, at most this long. It is more
// than the page itself waits (1.2 s for a picture, then its frame on the glass): ending sooner leaves the hole dark.
const LEAVE_MS=2500;
const refused=reason=>({film:false,refused:reason});
const numbers=(value,length)=>Array.isArray(value)&&value.length===length&&value.every(Number.isFinite);

export class FilmBelow {
 constructor(stream,{now=()=>performance.now(),timing=()=>{},silent=()=>{}}={}){
  Object.assign(this,{stream,now,timing,silent,source:stream.regionSource,worker:stream.regionSource.nativeWorker});
 }
 // Synchronous: what a leased frame needs, for the film. No protected field may be anywhere on the page.
 current(){
  const {stream,source}=this;
  return !this.ended&&stream.film===this&&stream.regionSource===source&&!stream.parked&&!stream.rebinding&&source.valid()
   &&source.attested===true&&source.regions?.tracker?.().targets===false
   &&(!source.connection?.presentationFence||source.connection.presentationFence.stable(Date.now()))
   &&stream.regionLease.isAlive()&&stream.regionWindow.isCurrent();
 }
 async verified(){
  const publish=this.stream.regionLease.publishCurrent;
  return (publish?await publish.call(this.stream.regionLease):await this.stream.regionLease.isCurrent())===true&&await this.source.occluded?.()!==true;
 }
 async start(screen,spot){
  this.stream.film=this;
  try{
   // Asked again after the wait: a film that ended meanwhile must not be opened in the worker, nobody would close it.
   if(!this.current()||!await this.verified()||!this.current())return this.end('not_now');
   const opened=await this.worker.request('film',{screen,spot});
   if(opened?.film!==true)return this.end(opened?.refused??'refused');
   if(this.leaving||!this.current())return this.end(this.leaving?'left':'not_now');
   const shown=new Promise(resolve=>{this.shown=resolve;});
   // The stream rests from here on: its own retire comes before the film's first permission.
   this.rest(true);
   this.lastVerified=this.lastCheck=this.now();this.worker.admitFilm(this);this.renew();
   this.timer=setInterval(()=>this.renew(),RENEW_MS);this.timer.unref?.();
   const late=setTimeout(()=>this.end('no_picture'),FIRST_PICTURE_MS);
   await shown;clearTimeout(late);
   if(this.ended)return refused(this.ended);
   this.timing('film_below_shown',timestamp());
   return {film:true};
  }catch{return this.end('refused');}
 }
 async move(spot){
  try{
   const moved=await this.worker.request('film',{spot});
   return moved?.film===true&&!this.ended?{film:true,pictures:Number.isSafeInteger(moved.pictures)?moved.pictures:0}:this.end(moved?.refused??'refused');
  }catch{return this.end('refused');}
 }
 renew(){
  const age=this.now()-this.lastVerified;
  if(!this.current()||age>=VERIFIED_MS+LATE_MS){this.end('not_current');return;}
  if(!this.checking&&this.now()-this.lastCheck>=CHECK_MS){
   this.checking=true;this.lastCheck=this.now();
   void this.verified().then(ok=>{this.checking=false;if(!ok)this.end('not_current');else if(!this.ended){this.lastVerified=this.now();this.renew();}},()=>{this.checking=false;this.end('not_current');});
  }
  this.permit();
 }
 // Never longer than the last check counts, whoever asks. By the wall clock, which the worker reads too:
 // performance.now() stands still while a phone sleeps.
 permit(){
  const left=Math.min(PERMISSION_MS,this.lastVerified+VERIFIED_MS-this.now());
  if(left>0)this.worker.notify({film_allow:{generation:this.generation,until_ms:Date.now()+left}},true);
 }
 // The worker says that the film's first picture is on its way to the glass, or that the screen is gone.
 news(shown){if(shown)this.shown?.();else this.end('screen_gone');}
 // The page wants its own pictures: the stream wakes now, the film goes when the page has one (its second call) or soon.
 leave(){
  if(this.ended)return {film:false};
  if(this.leaving){this.end('left');return {film:false};}
  this.rest(false);this.leaving=setTimeout(()=>this.end('left'),LEAVE_MS);
  return {film:true};
 }
 rest(value){if(Boolean(this.resting)===value)return;this.resting=value;this.silent(value);}
 end(reason){
  if(this.ended)return refused(this.ended);
  this.ended=reason;clearInterval(this.timer);clearTimeout(this.leaving);
  this.worker.closeFilm(this);
  if(this.stream.film===this)this.stream.film=null;
  this.rest(false);this.shown?.();
  this.timing(`film_below_ended ${/^[a-z_ ]{1,40}$/.test(reason)?reason.replaceAll(' ','_'):'refused'}`,timestamp());
  return refused(reason);
 }
}

/** One request of the phone's own page: `spot` puts the film below its hole or moves it (the same one again
 *  asks how many pictures it showed since), none gives the pictures back. */
export async function filmBelow(host,command,scope){
 if(command.focused_agent||command._agent_input)throw new UserDomainRefusal('not_granted');
 const stream=host.displaySessions.require(command.subscription_id,scope,command.generation),{spot,screen}=command;
 stream.lastCreditAt=Date.now();stream.expires=Date.now()+60_000;host.armDisplayExpiry(stream);
 if(spot===undefined||spot===null)return stream.film?stream.film.leave():{film:false};
 if(!numbers(spot.place,4)||!numbers(spot.view,2)||Object.keys(spot).length!==2)throw new UserDomainRefusal('stale_reference','display_retired');
 // Only the kernel fills in the screen, and only for the page on that very screen.
 if(typeof screen!=='string'||!screen.startsWith('/'))return refused('not_this_screen');
 if(stream.regionTarget?.kind!=='region'||typeof stream.regionSource?.nativeWorker?.admitFilm!=='function')return refused('no_native_region');
 if(stream.film)return stream.film.leaving||!stream.film.resting?refused('not_now'):stream.film.move(spot);
 return new FilmBelow(stream,{timing:host.timing,silent:value=>{
  stream.rest(value);host.cpuGovernor?.setParked(stream.subscription_id,Boolean(stream.silent));
 }}).start(screen,spot);
}

/** The screen locks: every film is off the glass before the answer. */
export async function hideFilms(host){
 const films=[...host.displays.values()].map(stream=>stream.film).filter(Boolean);
 for(const film of films)film.end('locked');
 await Promise.all(films.map(film=>film.worker.request('film_hide',{}).catch(()=>{})));
 return {hidden:films.length};
}
