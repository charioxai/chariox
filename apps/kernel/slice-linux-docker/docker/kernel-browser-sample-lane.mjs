// MD-DISPLAY-02/04: CDP screenshot may temporarily change viewport geometry.
// Serialize physical input with sampling only, never with decode/encode/pacing.
const SAMPLE_STARVE_MS = 250;
export class SampleLane {
  constructor(starveMs = SAMPLE_STARVE_MS) { this.active=false;this.waiting=[];this.starveMs=starveMs; }
  run(kind,operation) {
    if(typeof operation!=='function')return Promise.reject(new TypeError('MD-DISPLAY: sample lane operation must be a function'));
    if(this.waiting.length>=64)return Promise.reject(Error('MD-DISPLAY: sample lane full'));
    return new Promise((resolve,reject)=>{this.waiting.push({kind,operation,resolve,reject,queuedAt:Date.now()});this.pump()});
  }
  pump() {
    if(this.active||!this.waiting.length)return;
    let pick=this.waiting.findIndex(x=>x.kind==='input'||x.kind==='wheel');
    if(pick>=0&&this.waiting[pick].kind==='wheel'){
      const hasNonWheelInput=this.waiting.some(x=>x.kind==='input');
      const oldest=this.waiting[0];
      if(!hasNonWheelInput&&oldest.kind!=='input'&&oldest.kind!=='wheel'&&Date.now()-oldest.queuedAt>=this.starveMs){
        pick=0;
      }
    }
    const next=this.waiting.splice(pick<0?0:pick,1)[0];this.active=true;
    Promise.resolve().then(next.operation).then(next.resolve,next.reject).finally(()=>{this.active=false;this.pump()});
  }
}
