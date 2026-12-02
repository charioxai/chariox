# MP-08/MP-10/MP-11 observes actual headed viewer X11 pixels equally for S/V/M/C.
# Measurement only; never serves screenshots as the product's display transport.
import ctypes as C,os,time,json,sys,select,hashlib,threading

def record_target_match(active, pixels, diff, columns_count, rows_count, fdiff, fcols_count, frows_count, target_ok, caret_only, now):
 fcaret=fcols_count<=active['caret_columns'] and frows_count>=active['roi'][3]*.4
 fresh_frame=fdiff>=active['threshold'] and fcols_count>=active['columns'] and not fcaret
 if fresh_frame:active['last']=pixels
 qualifies=diff>=active['threshold'] and columns_count>=active['columns'] and target_ok and not caret_only
 intervals=active.setdefault('target_intervals',[])
 if qualifies:
  if active['was_target_ok'] and intervals:intervals[-1]['end']=now
  else:intervals.append({'start':now,'end':now})
 emitted=False
 if qualifies and fresh_frame:
  active['changes'].append({'at':now,'changed_pixels':diff,'frame_diff':fdiff,'frame_columns':fcols_count,'changed_columns':columns_count,'changed_rows':rows_count})
  emitted=True
 active['was_target_ok']=bool(qualifies)
 return emitted

def eval_target_match(active, pixels, diff, columns, rows, target_ok, caret_only, now):
 import numpy as np
 fchanged=np.any(np.abs(pixels[:,:,:3].astype(np.int16)-active['last'][:,:,:3].astype(np.int16))>24,axis=2)&~active['mask']
 fdiff=int(fchanged.sum());fcols=np.where(fchanged.any(axis=0))[0];frows=np.where(fchanged.any(axis=1))[0]
 return record_target_match(active, pixels, diff, len(columns), len(rows), fdiff, len(fcols), len(frows), target_ok, caret_only, now)

def _run_main():
 import numpy as np
 from PIL import Image as PILImage
 lib=C.CDLL('libX11.so.6');lib.XOpenDisplay.argtypes=[C.c_char_p];lib.XOpenDisplay.restype=C.c_void_p;d=lib.XOpenDisplay(os.environ['DISPLAY'].encode());assert d,'own viewer X display'
 lib.XDefaultRootWindow.argtypes=[C.c_void_p];lib.XDefaultRootWindow.restype=C.c_ulong;root=lib.XDefaultRootWindow(d)
 lib.XFlush.argtypes=[C.c_void_p]
 try:
  libxtst=C.CDLL('libXtst.so.6')
  libxtst.XTestFakeMotionEvent.argtypes=[C.c_void_p,C.c_int,C.c_int,C.c_int,C.c_ulong]
  libxtst.XTestFakeButtonEvent.argtypes=[C.c_void_p,C.c_uint,C.c_int,C.c_ulong]
 except Exception:
  libxtst=None
 class Image(C.Structure):
  _fields_=[('width',C.c_int),('height',C.c_int),('xoffset',C.c_int),('format',C.c_int),('data',C.c_void_p),('byte_order',C.c_int),('bitmap_unit',C.c_int),('bitmap_bit_order',C.c_int),('bitmap_pad',C.c_int),('depth',C.c_int),('bytes_per_line',C.c_int),('bits_per_pixel',C.c_int),('red_mask',C.c_ulong),('green_mask',C.c_ulong),('blue_mask',C.c_ulong),('obdata',C.c_void_p)]
 lib.XGetImage.argtypes=[C.c_void_p,C.c_ulong,C.c_int,C.c_int,C.c_uint,C.c_uint,C.c_ulong,C.c_int];lib.XGetImage.restype=C.POINTER(Image);lib.XDestroyImage.argtypes=[C.POINTER(Image)];lib.XCloseDisplay.argtypes=[C.c_void_p]
 def grab(roi):
  x,y,w,h=map(int,roi);assert x>=0 and y>=0 and 1<=w<=512 and 1<=h<=512
  im=lib.XGetImage(d,root,x,y,w,h,C.c_ulong(-1).value,2);assert im,'ROI outside own display'
  try:return np.frombuffer(C.string_at(im.contents.data,im.contents.bytes_per_line*h),dtype=np.uint8).reshape(h,im.contents.bytes_per_line//4,4)[:,:w,:]
  finally:lib.XDestroyImage(im)
 def emit(v):print(json.dumps(v,separators=(',',':')),flush=True)
 lib.XQueryTree.argtypes=[C.c_void_p,C.c_ulong,C.POINTER(C.c_ulong),C.POINTER(C.c_ulong),C.POINTER(C.POINTER(C.c_ulong)),C.POINTER(C.c_uint)]
 lib.XGetGeometry.argtypes=[C.c_void_p,C.c_ulong,C.POINTER(C.c_ulong),C.POINTER(C.c_int),C.POINTER(C.c_int),C.POINTER(C.c_uint),C.POINTER(C.c_uint),C.POINTER(C.c_uint),C.POINTER(C.c_uint)];lib.XFree.argtypes=[C.c_void_p]
 def physical_window():
  r=C.c_ulong();parent=C.c_ulong();children=C.POINTER(C.c_ulong)();count=C.c_uint();assert lib.XQueryTree(d,root,C.byref(r),C.byref(parent),C.byref(children),C.byref(count));found=[]
  try:
   for i in range(count.value):
    x=C.c_int();y=C.c_int();width=C.c_uint();height=C.c_uint();border=C.c_uint();depth=C.c_uint()
    if lib.XGetGeometry(d,children[i],C.byref(r),C.byref(x),C.byref(y),C.byref(width),C.byref(height),C.byref(border),C.byref(depth))and width.value>100 and height.value>100 and depth.value==24 and x.value>=0 and y.value>=0:found.append({'left':x.value,'top':y.value,'width':width.value,'height':height.value,'border':border.value})
  finally:lib.XFree(children)
  assert found,'own headed browser physical window absent'
  return max(found,key=lambda b:b['width']*b['height'])
 def root_geometry():
  r=C.c_ulong();x=C.c_int();y=C.c_int();width=C.c_uint();height=C.c_uint();border=C.c_uint();depth=C.c_uint();assert lib.XGetGeometry(d,root,C.byref(r),C.byref(x),C.byref(y),C.byref(width),C.byref(height),C.byref(border),C.byref(depth));return {'width':width.value,'height':height.value}
 active=None;buffer=b''
 emit({'kind':'ready','items':['MP-08','MP-10','MP-11'],'method':'XGetImage of actual presented headed viewer, same sampler all paths'})
 try:
  while True:
   if select.select([sys.stdin],[],[],.004)[0]:
    data=os.read(sys.stdin.fileno(),65536)
    if not data:break
    buffer+=data
    while b'\n' in buffer:
     line,buffer=buffer.split(b'\n',1);cmd=json.loads(line)
     if cmd['op']=='geometry':emit({'kind':'geometry','id':cmd['id'],'bounds':physical_window(),'root':root_geometry()})
     elif cmd['op']=='arm':
      roi=cmd['roi'];base=grab(roi);active={'id':cmd['id'],'roi':roi,'base':base,'at':time.time()*1000,'input':None,'changes':[],'luminance_samples':[],'last':base,'was_target_ok':False,'mode':cmd.get('mode','latency'),'threshold':cmd.get('threshold',15),'columns':cmd.get('columns',2),'caret_columns':cmd.get('caret_columns',2),'mask':np.zeros(base.shape[:2],dtype=bool)}
      if cmd.get('luminance'):
       lo,hi=cmd['luminance'];assert 0<=lo<hi<=255
       if cmd.get('first_target_change'):
        mean=float(base[:,:,:3].mean());direction=1 if (lo+hi)/2>mean else -1
        lo,hi=(min(255,mean+40),255)if direction>0 else(0,max(0,mean-40))
       active['luminance']=(lo,hi)
      if cmd.get('target_file'):
       file=cmd['target_file'];ev_root=os.environ.get('VIDHOPS_EVIDENCE_ROOT','');allowed_target=(file.startswith('/root/.codex/evidence/browser-resume-20260930/vidlat/r6/') or (ev_root.startswith('/') and '..' not in file and file.startswith(ev_root.rstrip('/')+'/')))
       assert allowed_target and file.endswith('.png');target=np.asarray(PILImage.open(file).convert('RGB'));active['target']=target
       # MP-03/MP-08/MP-10/MP-11 settled target supplies a known heading-stroke mask.
       luminance=target.mean(axis=2);background=float(np.median(luminance));dark=luminance<background-60;light=luminance>background+60;polarity=1 if int(light.sum())>=int(dark.sum())else -1;ink=light if polarity==1 else dark
       if cmd.get('glyph_target'):
        baseline_file=cmd['target_baseline_file'];allowed_base=(baseline_file.startswith('/root/.codex/evidence/browser-resume-20260930/vidlat/r6/') or (ev_root.startswith('/') and '..' not in baseline_file and baseline_file.startswith(ev_root.rstrip('/')+'/')))
        assert allowed_base and baseline_file.endswith('.png')
        empty=np.asarray(PILImage.open(baseline_file).convert('RGB'));assert empty.shape==target.shape
        ink=(empty.mean(axis=2)-target.mean(axis=2))>=40
        # Discard the moved caret; retain the real settled public glyph strokes.
        ink[:,np.sum(ink,axis=0)>=ink.shape[0]*.4]=False
        active['glyph_target']=True;polarity=-1
       active['target_ink_mask']=ink;active['target_ink_polarity']=polarity;active['target_background_mask']=np.abs(luminance-background)<10;active['target_ink_pixels']=int(ink.sum())
       def ink_fraction(pixels):
        rgb=pixels[:,:,[2,1,0]].mean(axis=2);bg=float(np.median(rgb[active['target_background_mask']]))
        return float(np.mean((rgb[ink]-bg)*active['target_ink_polarity']>24))if ink.any()else 0.0
       active['target_ink_baseline_fraction']=ink_fraction(base);active['target_ink_baseline_absent']=active['target_ink_baseline_fraction']<.10 and active['target_ink_pixels']>=(4 if active.get('glyph_target')else 20)
      emit({'kind':'armed','id':active['id'],'roi':roi,'at':active['at'],'baseline_mean':float(base[:,:,:3].mean()),'target_already_visible':bool('luminance' in active and active['luminance'][0]<=float(base[:,:,:3].mean())<=active['luminance'][1])})
     elif cmd['op']=='begin' and active and cmd['id']==active['id']:active['input']=cmd['at']
     elif cmd['op']=='end' and active and cmd['id']==active['id']:
      changes=[v for v in active['changes'] if v['at']>=cmd['start'] and v['at']<=cmd['end']]
      intervals=[{'start':max(iv['start'],cmd['start']),'end':min(iv['end'],cmd['end'])} for iv in active.get('target_intervals',[]) if iv['end']>=cmd['start'] and iv['start']<=cmd['end']]
      emit({'kind':'frames','id':active['id'],'changes':changes,'fps':len(changes)/((cmd['end']-cmd['start'])/1000),'min_target_diff':active.get('min_target_diff'),'settled_at_end':bool(active.get('was_target_ok')),'target_intervals':intervals});active=None
     elif cmd['op']=='capture':
      pixels=grab(cmd['roi']);PILImage.fromarray(pixels[:,:,[2,1,0]]).save(cmd['file']);emit({'kind':'capture','id':cmd['id'],'roi':cmd['roi']})
     elif cmd['op']=='drag':
      assert libxtst,'libXtst required for physical X11 drag'
      def _run_drag(c=cmd):
       dd=lib.XOpenDisplay(os.environ['DISPLAY'].encode())
       try:
        x0,y0,x1,y1=int(c['x0']),int(c['y0']),int(c['x1']),int(c['y1']);steps=max(2,int(c.get('steps',6)))
        libxtst.XTestFakeMotionEvent(dd,-1,x0,y0,0);lib.XFlush(dd);time.sleep(0.012)
        libxtst.XTestFakeButtonEvent(dd,1,1,0);lib.XFlush(dd);time.sleep(0.012)
        for s in range(1,steps+1):
         libxtst.XTestFakeMotionEvent(dd,-1,int(round(x0+(x1-x0)*s/steps)),int(round(y0+(y1-y0)*s/steps)),0);lib.XFlush(dd);time.sleep(0.012)
        libxtst.XTestFakeButtonEvent(dd,1,0,0);lib.XFlush(dd)
       finally:
        if dd:lib.XCloseDisplay(dd)
        emit({'kind':'drag','id':c['id']})
      threading.Thread(target=_run_drag,daemon=True).start()
     elif cmd['op']=='cancel':active=None
     elif cmd['op']=='close':raise SystemExit(0)
   if active:
    now=time.time()*1000;pixels=grab(active['roi']);base=active['base']
    # Ignore idle animation before dispatch in latency mode; never mask in frames mode.
    if active['mode']!='frames' and active['input'] is None and now-active['at']<150:
     active['mask'] |= np.any(np.abs(pixels[:,:,:3].astype(np.int16)-base[:,:,:3].astype(np.int16))>24,axis=2)
    comparison=active['last'] if active['mode']=='frames' else base
    changed=np.any(np.abs(pixels[:,:,:3].astype(np.int16)-comparison[:,:,:3].astype(np.int16))>24,axis=2)&~active['mask']
    diff=int(changed.sum());columns=np.where(changed.any(axis=0))[0];rows=np.where(changed.any(axis=1))[0];caret_only=len(columns)<=active['caret_columns'] and len(rows)>=active['roi'][3]*.4
    if active['input'] is not None and now>=active['input'] and diff>=active['threshold'] and len(columns)>=active['columns'] and not caret_only and 'first_change_at'not in active:active['first_change_at']=now
    if 'target' in active and active['target_ink_baseline_absent'] and active['input'] is not None and now>=active['input'] and 'first_heading_ink_at'not in active:
     rgb=pixels[:,:,[2,1,0]].mean(axis=2);bg=float(np.median(rgb[active['target_background_mask']]));fraction=float(np.mean((rgb[active['target_ink_mask']]-bg)*active['target_ink_polarity']>24))
     if fraction>=.70:active['first_heading_ink_at']=now;active['first_heading_ink_fraction']=fraction
    target_diff=float(np.mean(np.any(np.abs(pixels[:,:,[2,1,0]].astype(np.int16)-active['target'].astype(np.int16))>24,axis=2))) if 'target' in active else 0.0
    if 'target' in active and active['input'] is not None and (active.get('min_target_diff') is None or target_diff<active['min_target_diff']):active['min_target_diff']=target_diff
    target_ok='target'not in active or target_diff<.025
    if active.get('glyph_target'):
     rgb=pixels[:,:,[2,1,0]].mean(axis=2);bg=float(np.median(rgb[active['target_background_mask']]));mask=active['target_ink_mask'];fraction=float(np.mean((rgb[mask]-bg)*active['target_ink_polarity']>24))if mask.any()else 0.0
     target_ok=active['target_ink_baseline_absent'] and fraction>=.70
    mean=float(pixels[:,:,:3].mean());
    if active['input'] is not None and len(active['luminance_samples'])<1500:active['luminance_samples'].append({'at':now,'mean':mean,'diff':diff})
    lo,hi=active.get('luminance',(0,255));target_ok=target_ok and lo<=mean<=hi
    if active['mode']=='target_matches':
     eval_target_match(active,pixels,diff,columns,rows,target_ok,caret_only,now)
    elif diff>=active['threshold'] and len(columns)>=active['columns'] and target_ok and not caret_only:
     if active['mode']=='frames':active['changes'].append({'at':now,'changed_pixels':diff});active['last']=pixels
     elif not active['changes'] or now-active['changes'][-1]['at']>3:active['changes'].append({'at':now,'changed_pixels':diff,'changed_columns':len(columns),'changed_rows':len(rows)})
    if active and active['mode']=='latency' and active['input'] is not None:
     candidate=next((v for v in active['changes'] if v['at']>=active['input']),None)
     if candidate:emit({'kind':'latency','id':active['id'],'input_at':active['input'],'presented_at':candidate['at'],'latency_ms':candidate['at']-active['input'],'changed_pixels':candidate['changed_pixels'],'changed_columns':candidate['changed_columns'],'changed_rows':candidate['changed_rows'],'caret_columns':active['caret_columns'],'first_qualifying_presented_change_at':active.get('first_change_at'),'first_change_latency_ms':active.get('first_change_at')-active['input']if active.get('first_change_at')else None,'roi':active['roi'],'luminance_samples':active['luminance_samples'],'qualified_mean':mean,'luminance_range':active.get('luminance'),'target_heading_ink':{'method':'known settled-heading foreground mask, >=70% known stroke pixels signed contrast>=24 levels against current heading background; real target chooses dark/light polarity; negative closed-panel stroke match<10%','target_pixels':active.get('target_ink_pixels'),'polarity':active.get('target_ink_polarity'),'baseline_fraction':active.get('target_ink_baseline_fraction'),'baseline_absent':active.get('target_ink_baseline_absent'),'first_fraction':active.get('first_heading_ink_fraction'),'first_presented_at':active.get('first_heading_ink_at'),'latency_ms':active.get('first_heading_ink_at')-active['input']if active.get('first_heading_ink_at')else None}if 'target' in active else None});active=None
     elif now-active['input']>8000:emit({'kind':'latency','id':active['id'],'input_at':active['input'],'latency_ms':None,'reason':'no qualifying presented pixel change within 8s','roi':active['roi'],'min_target_diff':active.get('min_target_diff')});active=None
 finally:lib.XCloseDisplay(d)

if __name__=='__main__':
 _run_main()
