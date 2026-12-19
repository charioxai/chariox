# MP-08/MP-10/MP-11: public runtime-only library roots, no provider state.
import unittest
from pathlib import Path
from unittest.mock import patch
from subprocess import CompletedProcess
from lan_codec_runtime import codec_notices,codec_roots

class CodecRoots(unittest.TestCase):
 def test_bundled_ffmpeg_and_openh264_from_probe_without_ldconfig(self):
  report='MP-08/MP-10: native codec decoder=/public/codecs/libavcodec.so.61 (61.19.101) util=/public/codecs/libavutil.so.59 (59.39.100) va=/public/codecs/libva.so.2 va_drm=/public/codecs/libva-drm.so.2 drm=/public/codecs/libdrm.so.2 hw=h264_vaapi,h264_v4l2m2m encoder=/public/cisco.so (2.6.0)\n'
  with patch('subprocess.run',return_value=CompletedProcess([],0,report,'')),patch('subprocess.check_output',side_effect=AssertionError('ldconfig must not be called')),patch.object(Path,'is_file',return_value=True):
   self.assertEqual(
    codec_roots('/public/worker',{'CHARIOX_BROWSER_DISPLAY_OPENH264':'/public/cisco.so'}),
    [
     (Path('/public/codecs/libavcodec.so.61'),'libavcodec.so.61'),
     (Path('/public/codecs/libavutil.so.59'),'libavutil.so.59'),
     (Path('/public/codecs/libva.so.2'),'libva.so.2'),
     (Path('/public/codecs/libva-drm.so.2'),'libva-drm.so.2'),
     (Path('/public/codecs/libdrm.so.2'),'libdrm.so.2'),
     (Path('/public/cisco.so'),'libopenh264.so.8'),
    ],
   )

 def test_default_does_not_bundle_x264(self):
  report='MP-08/MP-10: native codec decoder=/public/codecs/libavcodec.so.61 (61.19.101) util=/public/codecs/libavutil.so.59 (59.39.100) va=/public/codecs/libva.so.2 va_drm=/public/codecs/libva-drm.so.2 drm=/public/codecs/libdrm.so.2 hw=h264_vaapi encoder=/public/codecs/libopenh264.so.8 (2.6.0)\n'
  with patch('subprocess.run',return_value=CompletedProcess([],0,report,'')),patch('subprocess.check_output',side_effect=AssertionError('ldconfig must not be called')),patch.object(Path,'is_file',return_value=True):
   self.assertEqual([name for _,name in codec_roots('/public/worker',{})],['libavcodec.so.61','libavutil.so.59','libva.so.2','libva-drm.so.2','libdrm.so.2','libopenh264.so.8'])

 def test_opt_in_x264_uses_probed_library_path(self):
  report='MP-08/MP-10: native codec decoder=/public/codecs/libavcodec.so.61 (61.19.101) util=/public/codecs/libavutil.so.59 (59.39.100) va=/public/codecs/libva.so.2 va_drm=/public/codecs/libva-drm.so.2 drm=/public/codecs/libdrm.so.2 hw=h264_vaapi encoder=/usr/lib/x86_64-linux-gnu/libx264.so.165 (build 165)\n'
  with patch('subprocess.run',return_value=CompletedProcess([],0,report,'')),patch('subprocess.check_output',side_effect=AssertionError('ldconfig must not be called')),patch.object(Path,'is_file',return_value=True):
   self.assertEqual(
    codec_roots('/public/worker',{'CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER':'libx264'}),
    [
     (Path('/public/codecs/libavcodec.so.61'),'libavcodec.so.61'),
     (Path('/public/codecs/libavutil.so.59'),'libavutil.so.59'),
     (Path('/public/codecs/libva.so.2'),'libva.so.2'),
     (Path('/public/codecs/libva-drm.so.2'),'libva-drm.so.2'),
     (Path('/public/codecs/libdrm.so.2'),'libdrm.so.2'),
     (Path('/usr/lib/x86_64-linux-gnu/libx264.so.165'),'libx264.so.165'),
    ],
   )

 def test_missing_dependency_refuses_packaging(self):
  report='MP-08/MP-10: native codec decoder=/public/codecs/libavcodec.so.61 (61.19.101) util=/public/codecs/libavutil.so.59 (59.39.100) va=/public/codecs/libva.so.2 va_drm=/public/codecs/libva-drm.so.2 drm=/public/codecs/libdrm.so.2 hw=h264_vaapi encoder=/public/codecs/libopenh264.so.8 (2.6.0)\n'
  with patch('subprocess.run',return_value=CompletedProcess([],0,report,'')),patch.object(Path,'is_file',return_value=False):
   with self.assertRaisesRegex(RuntimeError,'missing codec library'):codec_roots('/public/worker',{})

 def test_mismatched_ffmpeg_directories_refused(self):
  report='MP-08/MP-10: native codec decoder=/public/a/libavcodec.so.61 (61.19.101) util=/public/b/libavutil.so.59 (59.39.100) va=/public/a/libva.so.2 va_drm=/public/a/libva-drm.so.2 drm=/public/a/libdrm.so.2 hw=h264_vaapi encoder=/public/a/libopenh264.so.8 (2.6.0)\n'
  with patch('subprocess.run',return_value=CompletedProcess([],0,report,'')),patch.object(Path,'is_file',return_value=True):
   with self.assertRaisesRegex(RuntimeError,'one bundled codec directory'):codec_roots('/public/worker',{})

 def test_wrapper_exports_bundled_codec_dir(self):
  build_script=(Path(__file__).with_name('build-lan-kit.py')).read_text()
  self.assertIn('export CHARIOX_BROWSER_DISPLAY_CODEC_DIR="$base/lib"',build_script)
  self.assertIn('export CHARIOX_BROWSER_DISPLAY_OPENH264="$base/lib/libopenh264.so.8"',build_script)
  self.assertIn('codec_notices',build_script)

 def test_codec_notices_requires_lgpl_mit_licenses_and_notice(self):
  import tempfile
  with tempfile.TemporaryDirectory() as root:
   codec_dir=Path(root)
   for name in ['COPYING.LGPLv2.1','COPYING.VAAPI-MIT','FFMPEG-NOTICE.txt']:
    (codec_dir/name).write_text(name)
   self.assertEqual(
    codec_notices(codec_dir),
    [
     (codec_dir/'COPYING.LGPLv2.1','COPYING.LGPLv2.1'),
     (codec_dir/'COPYING.VAAPI-MIT','COPYING.VAAPI-MIT'),
     (codec_dir/'FFMPEG-NOTICE.txt','FFMPEG-NOTICE.txt'),
    ],
   )
   (codec_dir/'COPYING.VAAPI-MIT').unlink()
   with self.assertRaisesRegex(RuntimeError,'COPYING.VAAPI-MIT'):codec_notices(codec_dir)

if __name__=='__main__':unittest.main()
