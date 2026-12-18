"""MP-08/MP-10/MP-11: include the native worker's runtime-only codec roots."""
import os,re,subprocess
from pathlib import Path

# Matches apps/kernel/src/main.rs --display-native-codec-probe output:
# MP-08/MP-10: native codec decoder=<path> (<ver>) util=<path> (<ver>) va=<path> va_drm=<path> drm=<path> hw=<hw> encoder=<path> (<ver>)
_PROBE_LINE=re.compile(
 r'^MP-08/MP-10: native codec '
 r'decoder=(/.+?) \(\d+\.\d+\.\d+\) '
 r'util=(/.+?) \(\d+\.\d+\.\d+\) '
 r'va=(/.+?) '
 r'va_drm=(/.+?) '
 r'drm=(/.+?) '
 r'hw=\S+ '
 r'encoder=(/.+?) \((?:build \d+|\d+\.\d+\.\d+)\)$',
 re.M,
)

def codec_roots(worker, environment=None):
 env=dict(os.environ if environment is None else environment)
 probe=subprocess.run([str(worker),'--display-native-codec-probe'],env=env,capture_output=True,text=True,check=True)
 matches=_PROBE_LINE.findall(probe.stdout)
 if len(matches)!=1:raise RuntimeError('MP-10: native worker codec probe output missing or malformed')
 decoder_raw,util_raw,va_raw,va_drm_raw,drm_raw,encoder_raw=matches[0]
 decoder,util,va,va_drm,drm,encoder=Path(decoder_raw),Path(util_raw),Path(va_raw),Path(va_drm_raw),Path(drm_raw),Path(encoder_raw)
 if not re.fullmatch(r'libavcodec\.so\.\d+',decoder.name):
  raise RuntimeError('MP-10: native worker decoder ABI missing')
 if not re.fullmatch(r'libavutil\.so\.\d+',util.name):
  raise RuntimeError('MP-10: native worker util ABI missing')
 if not re.fullmatch(r'libva\.so\.\d+',va.name):
  raise RuntimeError('MP-10: native worker libva ABI missing')
 if not re.fullmatch(r'libva-drm\.so\.\d+',va_drm.name):
  raise RuntimeError('MP-10: native worker libva-drm ABI missing')
 if not re.fullmatch(r'libdrm\.so\.\d+',drm.name):
  raise RuntimeError('MP-10: native worker libdrm ABI missing')
 if len({decoder.parent,util.parent,va.parent,va_drm.parent,drm.parent})!=1:
  raise RuntimeError('MP-10: native worker FFmpeg and VAAPI libraries must come from one bundled codec directory')
 selected=env.get('CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER')
 if selected=='libx264':
  if not re.fullmatch(r'libx264\.so\.\d+',encoder.name):
   raise RuntimeError('MP-10: native worker x264 ABI missing')
  encoder_name=encoder.name
 else:
  encoder_name='libopenh264.so.8'
 roots=[
  (decoder,decoder.name),
  (util,util.name),
  (va,va.name),
  (va_drm,va_drm.name),
  (drm,drm.name),
  (encoder,encoder_name),
 ]
 for root,name in roots:
  if not root.is_file():raise RuntimeError('MP-10: missing codec library '+name)
 return roots

def codec_notices(codec_dir):
 directory=Path(codec_dir)
 notices=[]
 for name in ('COPYING.LGPLv2.1','COPYING.VAAPI-MIT','FFMPEG-NOTICE.txt'):
  path=directory/name
  if not path.is_file():raise RuntimeError('MP-10: missing FFmpeg/VAAPI notice file '+name)
  notices.append((path,name))
 return notices
