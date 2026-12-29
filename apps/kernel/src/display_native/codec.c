// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/* MP-08/MP-10/MP-11: native software stripes with identical input/output
 * masking gates. Codec dependencies remain private until admitted delivery. */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <errno.h>
#include <limits.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <stdio.h>
static double cpu_ms(void) {struct timespec t;clock_gettime(CLOCK_THREAD_CPUTIME_ID,&t);return t.tv_sec*1000.+t.tv_nsec/1000000.;}
#include <x264.h>
#include <libyuv/convert.h>
#include <libyuv/convert_from.h>
#include <libyuv/convert_from_argb.h>
#include <libyuv/scale_argb.h>
#include <libavcodec/avcodec.h>
#include <libavutil/avutil.h>
#include <libavutil/frame.h>
#include <libavutil/hwcontext.h>
#include <libavutil/opt.h>
#include <libavutil/log.h>
#include <libavutil/error.h>
#include <stdarg.h>
#include <pthread.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <sys/ioctl.h>
#include <linux/videodev2.h>

/* MP-08/MP-10/MP-11: Bookworm's FFmpeg 5 keeps the earlier profile names. */
#ifndef AV_PROFILE_H264_CONSTRAINED_BASELINE
#define AV_PROFILE_H264_CONSTRAINED_BASELINE FF_PROFILE_H264_CONSTRAINED_BASELINE
#endif
#ifndef AV_PROFILE_H264_BASELINE
#define AV_PROFILE_H264_BASELINE FF_PROFILE_H264_BASELINE
#endif
#ifndef AV_PROFILE_UNKNOWN
#define AV_PROFILE_UNKNOWN FF_PROFILE_UNKNOWN
#endif

/* MP-08/MP-10 (owner 2026-10-09, as Selkies): codec libraries are loaded at
 * runtime, never linked into the kernel. OpenH264 is the default software
 * encoder; x264 is an optional developer/operator opt-in
 * (CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER=libx264) and is not shipped in
 * releases. libavcodec/libavutil (output-guard H.264 decoder + h264_vaapi
 * hardware encoder) and MIT-licensed libva/libva-drm/libdrm are loaded
 * strictly from the release's bundled codec directory, never from the host
 * library search path. */
#define CX_X264_FUNCTIONS(F) F(x264_param_default_preset) F(x264_param_apply_profile) F(x264_picture_alloc) \
    F(x264_picture_clean) F(x264_encoder_parameters) F(x264_encoder_reconfig) F(x264_encoder_encode) \
    F(x264_encoder_close)
#define CX_AVCODEC_FUNCTIONS(F) F(avcodec_version) F(av_packet_free) F(avcodec_free_context) \
    F(avcodec_open2) F(avcodec_alloc_context3) F(av_packet_alloc) \
    F(avcodec_send_packet) F(avcodec_send_frame) F(avcodec_receive_packet) F(avcodec_receive_frame) \
    F(avcodec_find_encoder_by_name) F(avcodec_find_decoder) F(av_new_packet)
#define CX_AVUTIL_FUNCTIONS(F) F(avutil_version) F(av_frame_free) F(av_frame_alloc) \
    F(av_dict_set) F(av_buffer_unref) F(av_strerror) \
    F(av_log_set_callback) F(av_log_default_callback) F(av_hwframe_transfer_data) F(av_hwframe_get_buffer) \
    F(av_hwframe_ctx_init) F(av_hwframe_ctx_alloc) F(av_hwdevice_ctx_create) F(av_frame_unref) \
    F(av_frame_make_writable) F(av_frame_get_buffer) F(av_dict_free)
#define CX_POINTER(name) static __typeof__(&name) cx_##name;
CX_X264_FUNCTIONS(CX_POINTER)
CX_AVCODEC_FUNCTIONS(CX_POINTER)
CX_AVUTIL_FUNCTIONS(CX_POINTER)
/* x264 versions its entry point: x264_encoder_open_<X264_BUILD>. */
static __typeof__(&x264_encoder_open) cx_x264_encoder_open;
/* openh264.c */
int cx_openh264_available(void);
const char *cx_openh264_info(void);
void *cx_openh264_open(int width,int height,int bitrate,int threads,int max_qp,double *model);
int cx_openh264_rate(void *encoder,int bitrate);
int cx_openh264_key_bytes(void *encoder);
int cx_openh264_refining(void *encoder);
int cx_openh264_restart(void *encoder);
int cx_openh264_encode(void *encoder,uint8_t *const planes[3],const int strides[3],int width,int height,uint64_t sequence,uint8_t **packet,size_t *capacity,int *key);
void cx_openh264_close(void *encoder);
#define CX_TEXT2(x) #x
#define CX_TEXT(x) CX_TEXT2(x)
static pthread_once_t runtime_once=PTHREAD_ONCE_INIT;
static int runtime_x264,runtime_av,runtime_vaapi_encoder,runtime_v4l2m2m_encoder;
static char loaded_avcodec[PATH_MAX+64];
static char loaded_avutil[PATH_MAX+64];
static char loaded_va[PATH_MAX+64];
static char loaded_va_drm[PATH_MAX+64];
static char loaded_drm[PATH_MAX+64];
static char loaded_x264[PATH_MAX+64];
static char probe_report[PATH_MAX*6+512];
static int runtime_resolve(void *library,const char *name,void **slot){return library&&(*slot=dlsym(library,name))!=NULL;}
static int path_in_dir(const char *path,const char *dir) {
    if(!path||!dir||path[0]!='/'||dir[0]!='/')return 0;
    size_t dlen=strlen(dir);
    if(dlen==1&&dir[0]=='/')return path[0]=='/'&&strchr(path+1,'/')==NULL;
    return strncmp(path,dir,dlen)==0&&path[dlen]=='/'&&strchr(path+dlen+1,'/')==NULL;
}
/* Resolve the release's bundled codec directory: an explicit absolute
 * CHARIOX_BROWSER_DISPLAY_CODEC_DIR override, or derived from /proc/self/exe
 * (<prefix>/lib/chariox/display-codecs when the executable lives in
 * <prefix>/bin, or <exe_dir> for a flat release directory). Never falls back
 * to host library search paths. */
int cx_codec_release_dir(char *out,size_t size) {
    const char *override=getenv("CHARIOX_BROWSER_DISPLAY_CODEC_DIR");
    if(override&&override[0]){
        if(override[0]!='/')return -1;
        size_t len=strlen(override);
        while(len>1&&override[len-1]=='/')len--;
        if(len>=size)return -1;
        memcpy(out,override,len);out[len]='\0';
        return 0;
    }
    char exe[PATH_MAX];
    ssize_t n=readlink("/proc/self/exe",exe,sizeof(exe)-1);
    if(n<=0||(size_t)n>=sizeof(exe))return -1;
    exe[n]='\0';
    char *slash=strrchr(exe,'/');
    if(!slash)return -1;
    if(slash==exe){if(size<2)return -1;out[0]='/';out[1]='\0';return 0;}
    *slash='\0';
    char *parent_slash=strrchr(exe,'/');
    if(parent_slash&&strcmp(parent_slash+1,"bin")==0){
        size_t prefix_len=(size_t)(parent_slash-exe);
        int written=snprintf(out,size,"%.*s/lib/chariox/display-codecs",(int)prefix_len,exe);
        return written>0&&(size_t)written<size?0:-1;
    }
    size_t len=strlen(exe);
    if(len>=size)return -1;
    memcpy(out,exe,len+1);
    return 0;
}
static void runtime_load(void) {
    const char *encoder=getenv("CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER");
    if(encoder&&!strcmp(encoder,"libx264")){
        const char *target="libx264.so." CX_TEXT(X264_BUILD);
        void *x264=dlopen(target,RTLD_NOW|RTLD_LOCAL);
        int ready=runtime_resolve(x264,"x264_encoder_open_" CX_TEXT(X264_BUILD),(void **)&cx_x264_encoder_open);
#define CX_RESOLVE(library,name) ready=ready&&runtime_resolve(library,#name,(void **)&cx_##name);
#define CX_RESOLVE_X264(name) CX_RESOLVE(x264,name)
        CX_X264_FUNCTIONS(CX_RESOLVE_X264)
        runtime_x264=ready;
        if(runtime_x264){
            Dl_info info;memset(&info,0,sizeof(info));
            const char *path=(dladdr((void *)cx_x264_encoder_open,&info)&&info.dli_fname)?info.dli_fname:target;
            snprintf(loaded_x264,sizeof(loaded_x264),"%s (build %d)",path,X264_BUILD);
        } else {
            fprintf(stderr,"MD-DISPLAY: native codec unavailable: opt-in libx264 requires %s (%s)\n",target,dlerror()?:"not found");
        }
    }
    char dir[PATH_MAX];
    if(cx_codec_release_dir(dir,sizeof(dir))!=0){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: could not resolve release codec directory (CHARIOX_BROWSER_DISPLAY_CODEC_DIR must be an absolute path when set)\n");
        return;
    }
    char drm_path[PATH_MAX],va_path[PATH_MAX],va_drm_path[PATH_MAX],avutil_path[PATH_MAX],avcodec_path[PATH_MAX];
    int dlen=snprintf(drm_path,sizeof(drm_path),"%s/libdrm.so.2",dir);
    int vlen=snprintf(va_path,sizeof(va_path),"%s/libva.so.2",dir);
    int vdlen=snprintf(va_drm_path,sizeof(va_drm_path),"%s/libva-drm.so.2",dir);
    int ulen=snprintf(avutil_path,sizeof(avutil_path),"%s/libavutil.so." CX_TEXT(LIBAVUTIL_VERSION_MAJOR),dir);
    int clen=snprintf(avcodec_path,sizeof(avcodec_path),"%s/libavcodec.so." CX_TEXT(LIBAVCODEC_VERSION_MAJOR),dir);
    if(dlen<=0||(size_t)dlen>=sizeof(drm_path)||vlen<=0||(size_t)vlen>=sizeof(va_path)||vdlen<=0||(size_t)vdlen>=sizeof(va_drm_path)||ulen<=0||(size_t)ulen>=sizeof(avutil_path)||clen<=0||(size_t)clen>=sizeof(avcodec_path)){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: release codec path exceeds PATH_MAX\n");
        return;
    }
    /* Load bundled libdrm/libva/libva-drm/libavutil by exact path in dependency
     * order first so a missing release file can never silently resolve to a
     * host library through DT_NEEDED. */
    void *drm=dlopen(drm_path,RTLD_NOW|RTLD_LOCAL);
    if(!drm){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: missing bundled release library %s (%s); reinstall the complete Chariox release\n",drm_path,dlerror()?:"not found");
        return;
    }
    void *va=dlopen(va_path,RTLD_NOW|RTLD_LOCAL);
    if(!va){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: missing bundled release library %s (%s); reinstall the complete Chariox release\n",va_path,dlerror()?:"not found");
        return;
    }
    void *va_drm=dlopen(va_drm_path,RTLD_NOW|RTLD_LOCAL);
    if(!va_drm){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: missing bundled release library %s (%s); reinstall the complete Chariox release\n",va_drm_path,dlerror()?:"not found");
        return;
    }
    void *avu=dlopen(avutil_path,RTLD_NOW|RTLD_LOCAL);
    if(!avu){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: missing bundled release library %s (%s); reinstall the complete Chariox release\n",avutil_path,dlerror()?:"not found");
        return;
    }
    void *avc=dlopen(avcodec_path,RTLD_NOW|RTLD_LOCAL);
    if(!avc){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: missing bundled release library %s (%s); reinstall the complete Chariox release\n",avcodec_path,dlerror()?:"not found");
        return;
    }
    void *sym_drm=NULL,*sym_va=NULL,*sym_va_drm=NULL;
    if(!runtime_resolve(drm,"drmGetVersion",&sym_drm)||!runtime_resolve(va,"vaInitialize",&sym_va)||!runtime_resolve(va_drm,"vaGetDisplayDRM",&sym_va_drm)){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: bundled release VAAPI libraries %s, %s, and %s are missing required symbols; reinstall the complete Chariox release\n",va_path,va_drm_path,drm_path);
        return;
    }
    int ready=1;
#define CX_RESOLVE_AVUTIL(name) CX_RESOLVE(avu,name)
#define CX_RESOLVE_AVCODEC(name) CX_RESOLVE(avc,name)
    CX_AVUTIL_FUNCTIONS(CX_RESOLVE_AVUTIL)
    CX_AVCODEC_FUNCTIONS(CX_RESOLVE_AVCODEC)
    if(!ready){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: bundled release libraries %s and %s are missing required FFmpeg symbols; reinstall the complete Chariox release\n",avcodec_path,avutil_path);
        return;
    }
    /* Verify runtime major versions match the headers this kernel compiled against. */
    unsigned uver=cx_avutil_version(),cver=cx_avcodec_version();
    if(AV_VERSION_MAJOR(uver)!=LIBAVUTIL_VERSION_MAJOR||AV_VERSION_MAJOR(cver)!=LIBAVCODEC_VERSION_MAJOR){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: bundled release libraries %s (%u.%u.%u) and %s (%u.%u.%u) do not match compiled ABI %d/%d\n",
            avcodec_path,AV_VERSION_MAJOR(cver),AV_VERSION_MINOR(cver),AV_VERSION_MICRO(cver),
            avutil_path,AV_VERSION_MAJOR(uver),AV_VERSION_MINOR(uver),AV_VERSION_MICRO(uver),
            LIBAVCODEC_VERSION_MAJOR,LIBAVUTIL_VERSION_MAJOR);
        return;
    }
    Dl_info dinfo,vinfo,vdinfo,uinfo,cinfo;
    memset(&dinfo,0,sizeof(dinfo));memset(&vinfo,0,sizeof(vinfo));memset(&vdinfo,0,sizeof(vdinfo));
    memset(&uinfo,0,sizeof(uinfo));memset(&cinfo,0,sizeof(cinfo));
    const char *actual_d=(dladdr(sym_drm,&dinfo)&&dinfo.dli_fname)?dinfo.dli_fname:drm_path;
    const char *actual_v=(dladdr(sym_va,&vinfo)&&vinfo.dli_fname)?vinfo.dli_fname:va_path;
    const char *actual_vd=(dladdr(sym_va_drm,&vdinfo)&&vdinfo.dli_fname)?vdinfo.dli_fname:va_drm_path;
    const char *actual_u=(dladdr((void *)cx_avutil_version,&uinfo)&&uinfo.dli_fname)?uinfo.dli_fname:avutil_path;
    const char *actual_c=(dladdr((void *)cx_avcodec_version,&cinfo)&&cinfo.dli_fname)?cinfo.dli_fname:avcodec_path;
    if(!path_in_dir(actual_d,dir)||!path_in_dir(actual_v,dir)||!path_in_dir(actual_vd,dir)||!path_in_dir(actual_u,dir)||!path_in_dir(actual_c,dir)){
        fprintf(stderr,"MD-DISPLAY: native codec unavailable: refused non-release codec libraries %s, %s, %s, %s, and %s (expected under %s)\n",actual_c,actual_u,actual_v,actual_vd,actual_d,dir);
        return;
    }
    snprintf(loaded_avcodec,sizeof(loaded_avcodec),"%s (%u.%u.%u)",actual_c,AV_VERSION_MAJOR(cver),AV_VERSION_MINOR(cver),AV_VERSION_MICRO(cver));
    snprintf(loaded_avutil,sizeof(loaded_avutil),"%s (%u.%u.%u)",actual_u,AV_VERSION_MAJOR(uver),AV_VERSION_MINOR(uver),AV_VERSION_MICRO(uver));
    snprintf(loaded_va,sizeof(loaded_va),"%s",actual_v);
    snprintf(loaded_va_drm,sizeof(loaded_va_drm),"%s",actual_vd);
    snprintf(loaded_drm,sizeof(loaded_drm),"%s",actual_d);
    runtime_vaapi_encoder=cx_avcodec_find_encoder_by_name("h264_vaapi")!=NULL;
    runtime_v4l2m2m_encoder=cx_avcodec_find_encoder_by_name("h264_v4l2m2m")!=NULL;
    runtime_av=1;
}
static int runtime_available(void) {
    pthread_once(&runtime_once,runtime_load);
    const char *encoder=getenv("CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER");
    /* MP-08/MP-10: a missing default must not silently opt into x264. */
    return runtime_av&&(encoder&&!strcmp(encoder,"libx264")?runtime_x264:cx_openh264_available());
}
#undef x264_encoder_open
#define CX_CALL(name) (*cx_##name)
#define x264_param_default_preset CX_CALL(x264_param_default_preset)
#define x264_param_apply_profile CX_CALL(x264_param_apply_profile)
#define x264_encoder_open CX_CALL(x264_encoder_open)
#define x264_picture_alloc CX_CALL(x264_picture_alloc)
#define x264_picture_clean CX_CALL(x264_picture_clean)
#define x264_encoder_parameters CX_CALL(x264_encoder_parameters)
#define x264_encoder_reconfig CX_CALL(x264_encoder_reconfig)
#define x264_encoder_encode CX_CALL(x264_encoder_encode)
#define x264_encoder_close CX_CALL(x264_encoder_close)
#define av_packet_free CX_CALL(av_packet_free)
#define av_frame_free CX_CALL(av_frame_free)
#define avcodec_free_context CX_CALL(avcodec_free_context)
#define av_frame_alloc CX_CALL(av_frame_alloc)
#define avcodec_open2 CX_CALL(avcodec_open2)
#define avcodec_alloc_context3 CX_CALL(avcodec_alloc_context3)
#define av_packet_alloc CX_CALL(av_packet_alloc)
#define av_dict_set CX_CALL(av_dict_set)
#define av_buffer_unref CX_CALL(av_buffer_unref)
#define avcodec_send_packet CX_CALL(avcodec_send_packet)
#define avcodec_send_frame CX_CALL(avcodec_send_frame)
#define avcodec_receive_packet CX_CALL(avcodec_receive_packet)
#define avcodec_receive_frame CX_CALL(avcodec_receive_frame)
#define avcodec_find_encoder_by_name CX_CALL(avcodec_find_encoder_by_name)
#define avcodec_find_decoder CX_CALL(avcodec_find_decoder)
#define av_strerror CX_CALL(av_strerror)
#define av_new_packet CX_CALL(av_new_packet)
#define av_log_set_callback CX_CALL(av_log_set_callback)
#define av_log_default_callback CX_CALL(av_log_default_callback)
#define av_hwframe_transfer_data CX_CALL(av_hwframe_transfer_data)
#define av_hwframe_get_buffer CX_CALL(av_hwframe_get_buffer)
#define av_hwframe_ctx_init CX_CALL(av_hwframe_ctx_init)
#define av_hwframe_ctx_alloc CX_CALL(av_hwframe_ctx_alloc)
#define av_hwdevice_ctx_create CX_CALL(av_hwdevice_ctx_create)
#define av_frame_unref CX_CALL(av_frame_unref)
#define av_frame_make_writable CX_CALL(av_frame_make_writable)
#define av_frame_get_buffer CX_CALL(av_frame_get_buffer)
#define av_dict_free CX_CALL(av_dict_free)

#define V4L2_MAX_PENDING 8
#define V4L2_MAX_IDLE_DRAINS 12
#define V4L2_MAX_HEADER_BYTES 65536
struct V4l2PendingFrame {
    int64_t pts;
    int protected_frame;
    int unprotected_claim;
    struct Rect *regions;
    size_t region_count;
};
struct V4l2Ops {
    int (*send_frame)(void *ctx,const AVFrame *frame);
    int (*receive_packet)(void *ctx,AVPacket *packet);
    void *ctx;
};
struct Rect { int left,top,right,bottom; };
struct RowResult { int row,y,height,key; uint64_t sequence,reference; const uint8_t *bytes; size_t length; };
struct Row {
    x264_t *codec;
    void *openh264;
    uint8_t *planes; /* I420 storage of rows whose picture x264 did not allocate. */
    x264_picture_t picture;
    int allocated,width,height,protected;
    AVCodecContext *hardware;
    int hardware_v4l2;
    struct V4l2Ops v4l2_ops;
    uint8_t *v4l2_header;
    size_t v4l2_header_len,v4l2_header_cap;
    struct V4l2PendingFrame v4l2_pending[V4L2_MAX_PENDING];
    size_t v4l2_pending_count;
    uint64_t v4l2_submitted;
    uint32_t v4l2_idle_drains;
    AVFrame *staging;
    AVCodecContext *decoder;
    AVFrame *decoded;
    uint8_t *previous,*packet,*rgb;
    float *offsets; /* MP-11: per-macroblock x264 quant offsets of protected rows. */
    size_t packet_capacity;
    uint64_t sequence;
    int64_t pts;
    /* x264 reconstruction (NV12) of the last encoded frame: bit-exact with
     * normative H.264 decoding; valid until this row's next encode/close. */
    const uint8_t *recon_y,*recon_uv;
    int recon_y_stride,recon_uv_stride;
    int stale; /* MP-11: the guard decoder skipped a packet; its frame certifies nothing until the next IDR. */
};
struct Codec { int width,height,bitrate,row_count,reduced,key_reduced,enc_width,enc_height,openh264; struct Row rows[8]; double models[8][2]; uint8_t *masked,*full; double cpu[6]; AVBufferRef *device; int v4l2m2m_ready; int hardware_requested,fallback; int unprotected; uint64_t guard_decodes; char diagnostic[4096]; };
/* MP-10/MP-11: bounded driver-only logs; never page content or pixels. */
static _Thread_local struct Codec *diagnosing;
static pthread_once_t diagnostic_once=PTHREAD_ONCE_INIT;
static void diagnostic_append(struct Codec *c,const char *text) {
    size_t used=strlen(c->diagnostic);if(used<sizeof(c->diagnostic)-1)snprintf(c->diagnostic+used,sizeof(c->diagnostic)-used,"%s",text);
}
static void hardware_log(void *context,int level,const char *format,va_list args) {
    if(diagnosing&&level<=AV_LOG_WARNING){char text[1024];va_list copy;va_copy(copy,args);vsnprintf(text,sizeof(text),format,copy);va_end(copy);diagnostic_append(diagnosing,text);}
    av_log_default_callback(context,level,format,args);
}
static void diagnostic_install(void){av_log_set_callback(hardware_log);}
static void diagnostic_status(struct Codec *c,const char *stage,int status) {
    char error[AV_ERROR_MAX_STRING_SIZE],text[256];av_strerror(status,error,sizeof(error));snprintf(text,sizeof(text),"%s: %s (%d)\n",stage,error,status);diagnostic_append(c,text);
}
const char *cx_codec_diagnostic(struct Codec *c){return c?c->diagnostic:"";}
void cx_codec_cpu(struct Codec *c,double *out) {if(!out)return;if(!c){memset(out,0,sizeof(c->cpu));return;}memcpy(out,c->cpu,sizeof(c->cpu));}
static void row_close(struct Row *row) {
    if (row->codec) x264_encoder_close(row->codec);
    if (row->openh264) cx_openh264_close(row->openh264);
    if (row->allocated&&!row->planes) x264_picture_clean(&row->picture);
    free(row->planes);
    for (size_t i=0;i<row->v4l2_pending_count;i++) free(row->v4l2_pending[i].regions);
    free(row->v4l2_header);
    avcodec_free_context(&row->hardware);av_frame_free(&row->staging);
    avcodec_free_context(&row->decoder); av_frame_free(&row->decoded);
    free(row->previous);free(row->packet);free(row->rgb);free(row->offsets);memset(row,0,sizeof(*row));
}
void cx_codec_close(struct Codec *c) {
    if (!c) return;
    for (int r=0;r<8;r++) row_close(&c->rows[r]);
    av_buffer_unref(&c->device);free(c->masked);free(c->full);free(c);
}
static int v4l2m2m_queue_has_format(int fd,uint32_t type,uint32_t pixelformat) {
    for(uint32_t index=0;index<64;index++){
        struct v4l2_fmtdesc desc;memset(&desc,0,sizeof(desc));
        desc.index=index;desc.type=type;
        if(ioctl(fd,VIDIOC_ENUM_FMT,&desc)<0)break;
        if(desc.pixelformat==pixelformat)return 1;
    }
    return 0;
}
/* Row 1363: probe /dev/video0..63 for a Linux V4L2 M2M hardware H.264 encoder
 * (e.g. Qualcomm Venus on SDM845 phones). Checking both NV12 OUTPUT and H264
 * CAPTURE rejects cameras and M2M decoders without spawning noisy FFmpeg probes. */
static int v4l2m2m_probe_device(struct Codec *c) {
    for(int n=0;n<64;n++){
        char path[32];snprintf(path,sizeof(path),"/dev/video%d",n);
        if(access(path,R_OK|W_OK)!=0)continue;
        int fd=open(path,O_RDWR|O_NONBLOCK|O_CLOEXEC);
        if(fd<0)continue;
        struct v4l2_capability cap;memset(&cap,0,sizeof(cap));
        int ok=ioctl(fd,VIDIOC_QUERYCAP,&cap)==0;
        if(ok){
            uint32_t caps=(cap.capabilities&V4L2_CAP_DEVICE_CAPS)?cap.device_caps:cap.capabilities;
            int mplane=(caps&V4L2_CAP_VIDEO_M2M_MPLANE)!=0;
            int splane=(caps&V4L2_CAP_VIDEO_M2M)!=0;
            if(mplane||splane){
                uint32_t out_type=mplane?V4L2_BUF_TYPE_VIDEO_OUTPUT_MPLANE:V4L2_BUF_TYPE_VIDEO_OUTPUT;
                uint32_t cap_type=mplane?V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE:V4L2_BUF_TYPE_VIDEO_CAPTURE;
                if(v4l2m2m_queue_has_format(fd,out_type,V4L2_PIX_FMT_NV12)&&
                   v4l2m2m_queue_has_format(fd,cap_type,V4L2_PIX_FMT_H264)){
                    char note[192];
                    snprintf(note,sizeof(note),"%s: V4L2 M2M H.264 encoder (%s)\n",path,(const char *)cap.driver);
                    diagnostic_append(c,note);
                    close(fd);
                    return 1;
                }
            }
        }
        close(fd);
    }
    return 0;
}
struct Codec *cx_codec_open(int width,int height,int bitrate,int row_count,int reduced) {
    if ((row_count!=1&&row_count!=8)||!runtime_available())return NULL;
    struct Codec *c=calloc(1,sizeof(*c));
    if (!c) return NULL;
    const char *encoder=getenv("CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER");
    c->openh264=cx_openh264_available()&&!(runtime_x264&&encoder&&!strcmp(encoder,"libx264"));
    c->hardware_requested=!getenv("CHARIOX_BROWSER_DISPLAY_SOFTWARE")||strcmp(getenv("CHARIOX_BROWSER_DISPLAY_SOFTWARE"),"1");
    if(c->hardware_requested) {
        pthread_once(&diagnostic_once,diagnostic_install);
        for(int n=128;n<144&&!c->device;n++){
            char path[64];snprintf(path,sizeof(path),"/dev/dri/renderD%d",n);
            if(access(path,R_OK|W_OK)!=0)continue;
            diagnostic_append(c,path);diagnostic_append(c,": VAAPI device init\n");diagnosing=c;
            int status=av_hwdevice_ctx_create(&c->device,AV_HWDEVICE_TYPE_VAAPI,path,NULL,0);diagnosing=NULL;
            if(status<0)diagnostic_status(c,"av_hwdevice_ctx_create",status);
        }
        if(!c->device&&runtime_v4l2m2m_encoder&&v4l2m2m_probe_device(c)) {
            c->v4l2m2m_ready=1;
        }
        if(!c->device&&!c->v4l2m2m_ready&&!c->diagnostic[0]) {
            diagnostic_append(c,"No accessible VAAPI (/dev/dri/renderD128..143) or V4L2 M2M H.264 encoder (/dev/video0..63)\n");
        }
        if(!c->device&&!c->v4l2m2m_ready)c->fallback=1;
    }
    for (int r=0;r<8;r++) c->models[r][0]=c->models[r][1]=0.02; /* OpenH264 bits per activity at QP 45 (Wikipedia IDR) */
    c->width=c->enc_width=width;c->height=c->enc_height=height;c->bitrate=bitrate;c->row_count=row_count;c->reduced=reduced!=0;
    c->masked=malloc((size_t)width*height*4);
    if (!c->masked) { cx_codec_close(c);return NULL; }
    return c;
}
/* MP-08/MP-10: hardware owns the same masked input/output path. A failed
 * device/context is visible in diagnostics, never presented as acceleration. */
/* MP-08/MP-10: telemetry for the contention fallback actually applied. */
/* MP-11: set before each encode by the caller that PROVED the capture holds no
 * protected region; any other state (unknown, stale, protected) leaves it 0. */
void cx_codec_unprotected(struct Codec *c,int unprotected) {if(!c)return;c->unprotected=unprotected!=0;}
uint64_t cx_codec_guard_decodes(struct Codec *c) {return c?c->guard_decodes:0;}
int cx_codec_row_y(int height,int count,int index);
int cx_codec_recon_luma(const struct Codec *c,int x,int y) {
    if (!c||x<0||y<0||x>=c->width||y>=c->height) return -1;
    int r=0;while (r+1<c->row_count && y>=cx_codec_row_y(c->height,c->row_count,r+1))r++;
    const struct Row *row=&c->rows[r];
    if (!row->recon_y||row->width!=c->width) return -1;
    int local=y-cx_codec_row_y(c->height,c->row_count,r);
    return row->recon_y[(size_t)local*row->recon_y_stride+x];
}
int cx_codec_reduced(struct Codec *c) {return c&&c->row_count==1&&c->enc_width!=c->width;}
static int codec_hardware_active(const struct Codec *c) {
    if(!c||!c->hardware_requested||c->fallback)return 0;
    if(c->device)return 1;
    if(c->v4l2m2m_ready&&c->row_count==1&&c->width>=128&&c->height>=96&&!(c->width&1)&&!(c->height&1))return 2;
    return 0;
}
int cx_codec_backend(struct Codec *c) {return c&&c->hardware_requested?(codec_hardware_active(c)?1:2):0;}
int cx_codec_hardware_backend(struct Codec *c) {return codec_hardware_active(c);}
int cx_codec_openh264(struct Codec *c) {return c?c->openh264:0;}
/* MP-08/MP-10 (P2): a whole-frame OpenH264 picture above the QP floor refines on unchanged readbacks. */
int cx_codec_refining(struct Codec *c) {return c&&c->row_count==1&&c->rows[0].openh264&&cx_openh264_refining(c->rows[0].openh264);}
/* Row 1363: keep scheduling bounded idle drains while V4L2 M2M still holds submitted frames. */
int cx_codec_pending_hardware(struct Codec *c) {return c&&c->row_count==1&&c->rows[0].hardware_v4l2&&c->rows[0].v4l2_pending_count>0;}
static int v4l2m2m_open_profile(struct Codec *c,struct Row *row,const AVCodec *encoder,int h,int rate,int profile) {
    row->hardware=avcodec_alloc_context3(encoder);
    if(!row->hardware)return -1;
    AVCodecContext *ctx=row->hardware;
    ctx->width=c->width;ctx->height=h;ctx->pix_fmt=AV_PIX_FMT_NV12;ctx->time_base=(AVRational){1,60};ctx->framerate=(AVRational){60,1};ctx->gop_size=120;ctx->max_b_frames=0;
    ctx->profile=profile;ctx->level=51;ctx->bit_rate=(int64_t)rate*1000;ctx->rc_max_rate=ctx->bit_rate;ctx->rc_buffer_size=rate*50;ctx->thread_count=1;ctx->color_range=AVCOL_RANGE_MPEG;ctx->color_primaries=AVCOL_PRI_BT709;ctx->color_trc=AVCOL_TRC_BT709;ctx->colorspace=AVCOL_SPC_SMPTE170M;
    AVDictionary *options=NULL;av_dict_set(&options,"num_capture_buffers","4",0);av_dict_set(&options,"num_output_buffers","4",0);
    int status=avcodec_open2(ctx,encoder,&options);av_dict_free(&options);
    if(status<0)avcodec_free_context(&row->hardware);
    return status;
}
static int v4l2m2m_av_send_frame(void *ctx,const AVFrame *frame){return avcodec_send_frame((AVCodecContext *)ctx,frame);}
static int v4l2m2m_av_receive_packet(void *ctx,AVPacket *packet){return avcodec_receive_packet((AVCodecContext *)ctx,packet);}
static int v4l2m2m_open(struct Codec *c,struct Row *row,int h,int rate) {
    if(!c->v4l2m2m_ready||c->fallback||c->row_count!=1||c->width<128||h<96||(c->width&1)||(h&1))return -1;
    const AVCodec *encoder=avcodec_find_encoder_by_name("h264_v4l2m2m");
    if(!encoder)return -1;
    int status=v4l2m2m_open_profile(c,row,encoder,h,rate,AV_PROFILE_H264_CONSTRAINED_BASELINE);
    if(status<0)status=v4l2m2m_open_profile(c,row,encoder,h,rate,AV_PROFILE_H264_BASELINE);
    if(status<0)status=v4l2m2m_open_profile(c,row,encoder,h,rate,AV_PROFILE_UNKNOWN);
    if(status<0)return status;
    row->staging=av_frame_alloc();if(!row->staging){avcodec_free_context(&row->hardware);return -1;}
    row->staging->format=AV_PIX_FMT_NV12;row->staging->width=c->width;row->staging->height=h;
    status=av_frame_get_buffer(row->staging,32);
    if(status<0){av_frame_free(&row->staging);avcodec_free_context(&row->hardware);return status;}
    row->hardware_v4l2=1;
    row->v4l2_ops.send_frame=v4l2m2m_av_send_frame;
    row->v4l2_ops.receive_packet=v4l2m2m_av_receive_packet;
    row->v4l2_ops.ctx=row->hardware;
    return 0;
}
static int hardware_open(struct Codec *c,struct Row *row,int h,int rate) {
    if(!c->device||c->fallback)return -1;
    const AVCodec *encoder=avcodec_find_encoder_by_name("h264_vaapi");
    if(!encoder)return -1;
    row->hardware=avcodec_alloc_context3(encoder);
    if(!row->hardware)return -1;
    AVBufferRef *frames=av_hwframe_ctx_alloc(c->device);if(!frames)return -1;
    AVHWFramesContext *pool=(AVHWFramesContext*)frames->data;
    pool->format=AV_PIX_FMT_VAAPI;pool->sw_format=AV_PIX_FMT_NV12;pool->width=(c->width+15)&~15;pool->height=(h+15)&~15;pool->initial_pool_size=4;
    int pool_status=av_hwframe_ctx_init(frames);if(pool_status<0){av_buffer_unref(&frames);return pool_status;}
    AVCodecContext *ctx=row->hardware;
    ctx->hw_frames_ctx=frames;ctx->width=c->width;ctx->height=h;ctx->pix_fmt=AV_PIX_FMT_VAAPI;ctx->time_base=(AVRational){1,60};ctx->framerate=(AVRational){60,1};ctx->gop_size=120;ctx->max_b_frames=0;
    ctx->profile=AV_PROFILE_H264_CONSTRAINED_BASELINE;ctx->level=51;ctx->bit_rate=(int64_t)rate*1000;ctx->rc_max_rate=ctx->bit_rate;ctx->rc_buffer_size=rate*50;ctx->thread_count=1;ctx->color_range=AVCOL_RANGE_MPEG;ctx->color_primaries=AVCOL_PRI_BT709;ctx->color_trc=AVCOL_TRC_BT709;ctx->colorspace=AVCOL_SPC_SMPTE170M;
    AVDictionary *options=NULL;av_dict_set(&options,"rc_mode","VBR",0);av_dict_set(&options,"async_depth","1",0);
    int status=avcodec_open2(ctx,encoder,&options);av_dict_free(&options);if(status<0)return status;
    row->staging=av_frame_alloc();if(!row->staging)return -1;
    row->staging->format=AV_PIX_FMT_NV12;row->staging->width=c->width;row->staging->height=h;
    return av_frame_get_buffer(row->staging,32);
}
/* MP-08/MP-10/MP-11: unprotected whole-frame software motion may reduce for
 * contention or an oversized recovery key, to a geometry already admitted
 * by the presenter. Working hardware and protected streams stay native.
 * Native exact repair restores the original raster; scaled reconstruction
 * certifies no native pixels. */
static void motion_geometry(struct Codec *c,int protected) {
    c->enc_width=c->width;c->enc_height=c->height;
    if(c->row_count!=1||protected||codec_hardware_active(c)||!(c->reduced||c->key_reduced))return;
    if(c->width==1920&&c->height==1080){c->enc_width=1280;c->enc_height=720;}
    else if(c->width==2560&&c->height==1600){c->enc_width=1280;c->enc_height=800;}
}
/* MP-08/MP-10: Selkies/pixelflux rate control (encoders/software.rs): CBR
 * at the negotiated rate split by row height, VBV of 1.5 frames at 60 fps
 * (pixelflux vbv_bits with an infinite GOP), no filler. */
/* MP-08/MP-10/MP-11: OpenH264 pads partial macroblocks with black.
 * Align internal stripe edges so padding cannot contaminate visible seams.
 * This same geometry owns encoding, damage, masks and exact repair. */
int cx_codec_row_y(int height,int count,int index) {
    if(index==count)return height;
    int block=height>=16*count?16:2;
    return block*((height*index/count)/block);
}
/* MP-08/MP-10: Selkies/pixelflux capped-VBV CRF rate control (settings.py
 * default video_crf=25, VBV of 1.5 frames at 60 fps, no filler): caps easy
 * web-page P-frames instead of letting 8 Mbit/s ABR drop to QP 1..10 and
 * saturate lossy TCP links, while complex motion still uses the full rate. */
static int row_rate(struct Codec *c,int h) {int rate=(int)((double)c->bitrate*h/c->height/1000);return rate<16?16:rate;}
static int row_vbv(int rate) {int vbv=rate*3/120;return vbv<16?16:vbv;}
static void row_rate_control(x264_param_t *p,int rate) {
    p->rc.i_rc_method=X264_RC_CRF;p->rc.f_rf_constant=25.0f;p->rc.i_vbv_max_bitrate=rate;
    p->rc.i_vbv_buffer_size=row_vbv(rate);p->rc.b_filler=0;
}
static int row_open(struct Codec *c,struct Row *row,int h,int protected) {
    int rate=row_rate(c,h);row->protected=protected;
    /* A failed hardware init (VAAPI or V4L2 M2M) is software from this first key onward. */
    if(c->device&&!c->fallback){diagnosing=c;int status=hardware_open(c,row,h,rate);diagnosing=NULL;if(status<0){diagnostic_status(c,"h264_vaapi encoder init",status);c->fallback=2;avcodec_free_context(&row->hardware);av_frame_free(&row->staging);motion_geometry(c,protected);}}
    else if(c->v4l2m2m_ready&&!c->fallback&&c->row_count==1&&c->width>=128&&h>=96){diagnosing=c;int status=v4l2m2m_open(c,row,h,rate);diagnosing=NULL;if(status<0){diagnostic_status(c,"h264_v4l2m2m encoder init",status);c->fallback=2;row->hardware_v4l2=0;avcodec_free_context(&row->hardware);av_frame_free(&row->staging);motion_geometry(c,protected);}}
    int ew=c->row_count==1?c->enc_width:c->width,eh=c->row_count==1?c->enc_height:h;
    if(ew!=c->width&&!c->full&&!(c->full=malloc((size_t)ew*eh*4)))return -1;
    if (row->hardware) {
        /* Hardware paths convert ARGB directly into row->staging (NV12); no I420 picture needed. */
        row->width=ew;row->height=eh;
    } else if (c->openh264) {
        /* MP-11: no per-macroblock offsets here; a protected row caps its QP
         * so flat black masks stay black (output_safe decodes every packet). */
        long cores=sysconf(_SC_NPROCESSORS_ONLN);
        int threads=c->row_count==1?(int)(cores-1<1?1:cores-1>4?4:cores-1):1;
        /* x264 rates are kbit/s; OpenH264's API takes bit/s. */
        if (!(row->openh264=cx_openh264_open(ew,eh,rate*1000,threads,protected?36:0,c->models[row-c->rows]))) return -1;
        /* Own I420 planes, laid out as an x264 picture for the shared converters. */
        size_t luma=(size_t)ew*eh,chroma=(size_t)((ew+1)/2)*((eh+1)/2);
        if (!(row->planes=malloc(luma+2*chroma))) return -1;
        x264_image_t *img=&row->picture.img;img->i_csp=X264_CSP_I420;img->i_plane=3;
        img->plane[0]=row->planes;img->plane[1]=row->planes+luma;img->plane[2]=row->planes+luma+chroma;
        img->i_stride[0]=ew;img->i_stride[1]=img->i_stride[2]=(ew+1)/2;
        row->allocated=1;row->width=ew;row->height=eh;
    } else {
        x264_param_t p;
        if (x264_param_default_preset(&p,"ultrafast","zerolatency")) return -1;
        p.i_width=ew;p.i_height=eh;p.i_csp=X264_CSP_I420;
        /* MP-08/MP-10: whole-frame motion uses pixelflux's sliced threads,
         * clamp(cores-1,1,4); each of the eight stripe rows stays one thread. */
        long cores=sysconf(_SC_NPROCESSORS_ONLN);
        p.i_threads=c->row_count==1?(int)(cores-1<1?1:cores-1>4?4:cores-1):1;p.i_lookahead_threads=1;p.b_sliced_threads=p.i_threads>1;
        p.b_full_recon=1; /* Exact certificates require the complete output raster. */
        p.i_fps_num=60;p.i_fps_den=1;p.i_timebase_num=1;p.i_timebase_den=60;
        /* Infinite GOP: IDRs only on session reset (lost/retired references). */
        p.i_keyint_max=X264_KEYINT_MAX_INFINITE;p.i_scenecut_threshold=0;p.i_bframe=0;p.b_repeat_headers=1;p.b_annexb=1;p.i_log_level=X264_LOG_NONE;
        p.vui.b_fullrange=0;p.vui.i_colorprim=1;p.vui.i_transfer=1;p.vui.i_colmatrix=6;p.i_level_idc=51;
        row_rate_control(&p,rate);
        /* MP-08/MP-10: match Selkies/pixelflux (:qpmax=51) for all x264 streams.
         * x264's VBV emergency QPs (52..69) zero all coefficients to flat grey
         * (Y=128, U=V=128), blanking unprotected pages on congested IDRs too.
         * Quant offsets need AQ; protected rows keep minimal AQ strength. */
        p.rc.i_qp_max=51;
        if (protected){p.rc.i_aq_mode=X264_AQ_VARIANCE;p.rc.f_aq_strength=0.01f;}
        if (x264_param_apply_profile(&p,"baseline")) return -1;
        row->codec=x264_encoder_open(&p);
        if (!row->codec || x264_picture_alloc(&row->picture,X264_CSP_I420,ew,eh)) return -1;
        row->allocated=1;row->width=ew;row->height=eh;
        if (protected&&!(row->offsets=calloc((size_t)((ew+15)/16)*((eh+15)/16),sizeof(float))))return -1;
    }
    if ((c->row_count>1||row->hardware_v4l2)&&!(row->previous=malloc((size_t)c->width*h*4))) return -1;
    /* MP-11: protected rows keep an INDEPENDENT decode of every packet; the
     * hardware and OpenH264 paths have no reconstruction. x264 rows certify
     * repairs from x264's own reconstruction instead of decoding twice. */
    /* Scaled unprotected motion certifies no native pixels, so it has no
     * reconstruction to decode. Protected streams always stay native. */
    if (protected||row->hardware||(row->openh264&&ew==c->width)) {
        row->decoder=avcodec_alloc_context3(avcodec_find_decoder(AV_CODEC_ID_H264));
        row->decoded=av_frame_alloc(); row->rgb=protected?malloc((size_t)c->width*h*4):NULL;
        if (!row->decoder || !row->decoded || (protected&&!row->rgb)) return -1;
        row->decoder->thread_count=1;
        if (avcodec_open2(row->decoder,NULL,NULL)<0) return -1;
    }
    return 0;
}
/* MP-08/MP-10: retune a live session's rate without an IDR (pixelflux
 * reconfigure_rate). Hardware rows cannot; the caller reopens them. */
/* MP-08/MP-10/MP-11: admit capture only after the selected encoder and
 * independent H.264 output guard actually open. No display or GPU is needed. */
const char *cx_codec_decoder_library(void) {return "libavcodec.so." CX_TEXT(LIBAVCODEC_VERSION_MAJOR);}
int cx_codec_vaapi_encoder_available(void) {
    pthread_once(&runtime_once,runtime_load);
    return runtime_av&&runtime_vaapi_encoder;
}
int cx_codec_v4l2m2m_encoder_available(void) {
    pthread_once(&runtime_once,runtime_load);
    return runtime_av&&runtime_v4l2m2m_encoder;
}
const char *cx_codec_probe_report(void) {
    pthread_once(&runtime_once,runtime_load);
    const char *encoder=getenv("CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER");
    const char *enc_info=(encoder&&!strcmp(encoder,"libx264"))?(loaded_x264[0]?loaded_x264:"unavailable"):cx_openh264_info();
    const char *hw_info=runtime_vaapi_encoder&&runtime_v4l2m2m_encoder?"h264_vaapi,h264_v4l2m2m":
        runtime_vaapi_encoder?"h264_vaapi":
        runtime_v4l2m2m_encoder?"h264_v4l2m2m":"unavailable";
    snprintf(probe_report,sizeof(probe_report),"decoder=%s util=%s va=%s va_drm=%s drm=%s hw=%s encoder=%s",
        loaded_avcodec[0]?loaded_avcodec:"unavailable",
        loaded_avutil[0]?loaded_avutil:"unavailable",
        loaded_va[0]?loaded_va:"unavailable",
        loaded_va_drm[0]?loaded_va_drm:"unavailable",
        loaded_drm[0]?loaded_drm:"unavailable",
        hw_info,
        enc_info&&enc_info[0]?enc_info:"unavailable");
    return probe_report;
}
/* Return 0 when the codec is ready, 2 when bundled FFmpeg or opt-in libx264
 * libraries cannot load on this host (permanent: downloading OpenH264 will not
 * fix it), or 1 when only OpenH264 / encoder init is unavailable (retryable). */
int cx_codec_probe_status(void) {
    pthread_once(&runtime_once,runtime_load);
    if(!runtime_av)return 2;
    const char *encoder=getenv("CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER");
    int use_x264=encoder&&!strcmp(encoder,"libx264");
    if(use_x264&&!runtime_x264)return 2;
    if(!use_x264&&!cx_openh264_available())return 1;
    struct Codec c={.width=32,.height=32,.enc_width=32,.enc_height=32,.bitrate=800000,.row_count=1};
    c.openh264=!use_x264;
    int ready=row_open(&c,&c.rows[0],32,1)==0;
    row_close(&c.rows[0]);
    return ready?0:1;
}
int cx_codec_available(void) {
    return cx_codec_probe_status()==0;
}
int cx_codec_rate(struct Codec *c,int bitrate) {
    if (!c) return -1;
    for (int r=0;r<c->row_count;r++) if (c->rows[r].hardware||c->rows[r].hardware_v4l2) return -1;
    c->bitrate=bitrate;
    for (int r=0;r<c->row_count;r++) {
        struct Row *row=&c->rows[r];if(!row->codec&&!row->openh264)continue;
        int h=cx_codec_row_y(c->height,c->row_count,r+1)-cx_codec_row_y(c->height,c->row_count,r);
        if (row->openh264) {if (cx_openh264_rate(row->openh264,row_rate(c,h)*1000)) return -1;continue;}
        x264_param_t p;x264_encoder_parameters(row->codec,&p);row_rate_control(&p,row_rate(c,h));
        if (x264_encoder_reconfig(row->codec,&p)<0) return -1;
    }
    return 0;
}
/* All coordinates have been validated/intersected by the Rust control module.
 * Pad four pixels before conversion, then independently verify decoded RGB. */
void cx_mask(uint8_t *pixels,int width,int height,const struct Rect *regions,size_t count) {
    for (size_t n=0;n<count;n++) {
        int l=regions[n].left-4,t=regions[n].top-4,r=regions[n].right+4,b=regions[n].bottom+4;
        if (l<0)l=0;
        if (t<0)t=0;
        if (r>width)r=width;
        if (b>height)b=height;
        for (int y=t;y<b;y++) for (int x=l;x<r;x++) {
            uint8_t *p=pixels+((size_t)y*width+x)*4;
            p[0]=p[1]=p[2]=0;p[3]=255;
        }
    }
}
/* MP-08/MP-11: at a low rate (a 1.5-frame VBV IDR at Retina size) a lossy
 * macroblock straddling a mask edge flattens toward its bright neighbours,
 * and even a wholly black macroblock decodes grey at QP 51: the decoded mask
 * fails output_safe and every frame drops (IDR loop). Codec input masks cover
 * whole 16x16 macroblocks of each encoded row around the 4 px pad
 * (deblocking reaches at most 3 px into them), and those macroblocks are
 * coded at a much lower QP (flat black costs few bits). Exact paths keep
 * cx_mask; output_safe still decodes and checks every packet. */
static int mask_span(const struct Codec *c,const struct Rect *region,int y,int bottom,int *box) {
    int l=(region->left-4)&~15,r=(region->right+4+15)&~15,t=region->top-4,b=region->bottom+4;
    if (l<0)l=0;
    if (r>c->width)r=c->width;
    if (t<y)t=y;
    if (b>bottom)b=bottom;
    if (t>=b||l>=r)return 0;
    t=y+((t-y)&~15);b=y+((b-y+15)&~15);
    if (b>bottom)b=bottom;
    box[0]=l;box[1]=t;box[2]=r;box[3]=b;return 1;
}
static void mask_macroblocks(struct Codec *c,uint8_t *pixels,const struct Rect *regions,size_t count) {
    for (size_t n=0;n<count;n++) for (int row=0;row<c->row_count;row++) {
        int box[4],y=cx_codec_row_y(c->height,c->row_count,row),bottom=cx_codec_row_y(c->height,c->row_count,row+1);
        if (!mask_span(c,&regions[n],y,bottom,box))continue;
        for (int dy=box[1];dy<box[3];dy++) for (int x=box[0];x<box[2];x++) {
            uint8_t *p=pixels+((size_t)dy*c->width+x)*4;
            p[0]=p[1]=p[2]=0;p[3]=255;
        }
    }
}
static void mask_offsets(const struct Codec *c,struct Row *row,int y,int h,const struct Rect *regions,size_t count) {
    int columns=(row->width+15)/16,rows=(row->height+15)/16;
    for (int i=0;i<columns*rows;i++)row->offsets[i]=0;
    for (size_t n=0;n<count;n++) {
        int box[4];
        if (!mask_span(c,&regions[n],y,y+h,box))continue;
        for (int my=(box[1]-y)/16;my<(box[3]-y+15)/16&&my<rows;my++) for (int mx=box[0]/16;mx<(box[2]+15)/16&&mx<columns;mx++)
            row->offsets[my*columns+mx]=-30;
    }
}
static int output_safe(struct Row *row,const uint8_t *packet,size_t length,int width,int h,int y,const struct Rect *regions,size_t count) {
    if (!row->decoder)return 1;
    av_frame_unref(row->decoded);
    AVPacket *p=av_packet_alloc();
    if (!p || length>1024*1024 || av_new_packet(p,(int)length)<0) { av_packet_free(&p);return -1; }
    memcpy(p->data,packet,length);
    int status=avcodec_send_packet(row->decoder,p);av_packet_free(&p);
    if (status<0 || avcodec_receive_frame(row->decoder,row->decoded)<0) return -1;
    AVFrame *f=row->decoded;
    if (f->width!=width || f->height!=h || (f->format!=AV_PIX_FMT_YUV420P && f->format!=AV_PIX_FMT_YUVJ420P)) return -1;
    if (!row->rgb)return 1;
    if (I420ToARGB(f->data[0],f->linesize[0],f->data[1],f->linesize[1],f->data[2],f->linesize[2],row->rgb,width*4,width,h))return -1;
    for (size_t n=0;n<count;n++) {
        int top=regions[n].top>y?regions[n].top-y:0,bottom=regions[n].bottom<y+h?regions[n].bottom-y:h;
        for (int dy=top;dy<bottom;dy++) for (int x=regions[n].left;x<regions[n].right;x++) {
            uint8_t *v=row->rgb+((size_t)dy*width+x)*4;
            if (v[0]>32 || v[1]>32 || v[2]>32) { return 0; }
        }
    }
    return 1;
}
/* Classify Annex B NAL units so separate SPS/PPS capture buffers from
 * V4L2_MPEG_VIDEO_HEADER_MODE_SEPARATE are assembled with their coded picture
 * into one complete access unit before output_safe() decodes it. */
static void annexb_classify(const uint8_t *data,size_t len,int *has_nal,int *has_vcl,int *has_idr) {
    *has_nal=0;*has_vcl=0;*has_idr=0;
    size_t i=0;
    while (i+3<len) {
        size_t sc=0;
        if (data[i]==0 && data[i+1]==0 && data[i+2]==1) sc=3;
        else if (i+4<len && data[i]==0 && data[i+1]==0 && data[i+2]==0 && data[i+3]==1) sc=4;
        if (!sc) { i++; continue; }
        size_t pos=i+sc;
        if (pos>=len) break;
        uint8_t nal_type=data[pos]&0x1f;
        *has_nal=1;
        if (nal_type>=1 && nal_type<=5) *has_vcl=1;
        if (nal_type==5) *has_idr=1;
        i=pos+1;
    }
}
static int v4l2_header_append(struct Row *row,const uint8_t *data,size_t len) {
    if (len==0) return 0;
    if (len>V4L2_MAX_HEADER_BYTES || row->v4l2_header_len>V4L2_MAX_HEADER_BYTES-len) return -1;
    size_t needed=row->v4l2_header_len+len;
    if (row->v4l2_header_cap<needed) {
        uint8_t *buf=realloc(row->v4l2_header,needed);
        if (!buf) return -1;
        row->v4l2_header=buf;
        row->v4l2_header_cap=needed;
    }
    memcpy(row->v4l2_header+row->v4l2_header_len,data,len);
    row->v4l2_header_len=needed;
    return 0;
}
static int v4l2_pending_push(struct Row *row,int64_t pts,int protected_frame,int unprotected_claim,const struct Rect *regions,size_t count) {
    if (row->v4l2_pending_count>=V4L2_MAX_PENDING) return -1;
    struct Rect *copy=NULL;
    if (count>0) {
        copy=malloc(count*sizeof(*copy));
        if (!copy) return -1;
        memcpy(copy,regions,count*sizeof(*copy));
    }
    row->v4l2_pending[row->v4l2_pending_count++]=(struct V4l2PendingFrame){
        .pts=pts,
        .protected_frame=protected_frame,
        .unprotected_claim=unprotected_claim,
        .regions=copy,
        .region_count=count,
    };
    return 0;
}
static int v4l2_pending_pop(struct Row *row,int64_t pts,struct V4l2PendingFrame *out) {
    if (row->v4l2_pending_count==0) return -1;
    size_t idx=0;
    if (pts!=AV_NOPTS_VALUE) {
        int found=0;
        for (size_t i=0;i<row->v4l2_pending_count;i++) {
            if (row->v4l2_pending[i].pts==pts) { idx=i; found=1; break; }
        }
        if (!found) return -1;
    }
    for (size_t i=0;i<idx;i++) free(row->v4l2_pending[i].regions);
    *out=row->v4l2_pending[idx];
    size_t remain=row->v4l2_pending_count-(idx+1);
    if (remain>0) memmove(&row->v4l2_pending[0],&row->v4l2_pending[idx+1],remain*sizeof(row->v4l2_pending[0]));
    row->v4l2_pending_count=remain;
    return 0;
}
/* Receive V4L2 capture packets, buffering non-VCL SPS/PPS headers until a VCL
 * coded picture arrives and assembling them into row->packet.
 * Returns 1 when a complete access unit is ready, 0 on AVERROR(EAGAIN), -1 on error. */
static int v4l2m2m_receive_unit(struct Codec *c,struct Row *row,int *out_key,int64_t *out_pts,size_t *out_len) {
    for (int hops=0;hops<8;hops++) {
        AVPacket *packet=av_packet_alloc();
        if (!packet) return -1;
        int status=row->v4l2_ops.receive_packet(row->v4l2_ops.ctx,packet);
        if (status==AVERROR(EAGAIN)) {
            av_packet_free(&packet);
            return 0;
        }
        if (status<0) {
            diagnostic_status(c,"h264_v4l2m2m receive_packet",status);
            av_packet_free(&packet);
            return -1;
        }
        if (!packet->data || packet->size<=0 || packet->size>1024*1024) {
            diagnostic_append(c,"h264_v4l2m2m returned empty or oversized packet\n");
            av_packet_free(&packet);
            return -1;
        }
        int has_nal=0,has_vcl=0,has_idr=0;
        annexb_classify(packet->data,(size_t)packet->size,&has_nal,&has_vcl,&has_idr);
        if (!has_nal) {
            diagnostic_append(c,"h264_v4l2m2m returned non-Annex-B packet\n");
            av_packet_free(&packet);
            return -1;
        }
        if (!has_vcl) {
            if (v4l2_header_append(row,packet->data,(size_t)packet->size)<0) {
                diagnostic_append(c,"h264_v4l2m2m header buffer exceeded bound\n");
                av_packet_free(&packet);
                return -1;
            }
            av_packet_free(&packet);
            continue;
        }
        size_t total_len=row->v4l2_header_len+(size_t)packet->size;
        if (total_len==0 || total_len>1024*1024) {
            diagnostic_append(c,"h264_v4l2m2m assembled access unit exceeded 1 MiB bound\n");
            av_packet_free(&packet);
            return -1;
        }
        if (row->packet_capacity<total_len) {
            uint8_t *buffer=realloc(row->packet,total_len);
            if (!buffer) { av_packet_free(&packet); return -1; }
            row->packet=buffer;
            row->packet_capacity=total_len;
        }
        if (row->v4l2_header_len>0) memcpy(row->packet,row->v4l2_header,row->v4l2_header_len);
        memcpy(row->packet+row->v4l2_header_len,packet->data,(size_t)packet->size);
        row->v4l2_header_len=0;
        *out_len=total_len;
        *out_key=((packet->flags&AV_PKT_FLAG_KEY)!=0)||has_idr;
        *out_pts=packet->pts;
        av_packet_free(&packet);
        return 1;
    }
    diagnostic_append(c,"h264_v4l2m2m emitted excessive consecutive header packets without a picture\n");
    return -1;
}
static int v4l2_regions_equal(const struct V4l2PendingFrame *frame,const struct Rect *regions,size_t count) {
    if (frame->region_count!=count) return 0;
    if (count==0) return 1;
    return frame->regions && regions && memcmp(frame->regions,regions,count*sizeof(*regions))==0;
}
/* Drain one pending V4L2 M2M frame without submitting duplicate input when
 * capture is idle after an EAGAIN. Returns 1 on completed unit, 0 on bounded
 * EAGAIN wait, -1 on hardware error or bounded idle timeout. */
static int v4l2m2m_drain_frame(struct Codec *c,struct Row *row,int *out_key,size_t *out_len,struct V4l2PendingFrame *out_meta) {
    int64_t unit_pts=AV_NOPTS_VALUE;
    int rx=v4l2m2m_receive_unit(c,row,out_key,&unit_pts,out_len);
    if (rx<0) return -1;
    if (rx==0) {
        row->v4l2_idle_drains++;
        if (row->v4l2_idle_drains>=V4L2_MAX_IDLE_DRAINS) {
            diagnostic_append(c,"h264_v4l2m2m idle drain timed out with pending frame\n");
            return -1;
        }
        return 0;
    }
    row->v4l2_idle_drains=0;
    if (v4l2_pending_pop(row,unit_pts,out_meta)<0) {
        diagnostic_append(c,"h264_v4l2m2m drained packet pts did not match any pending frame\n");
        return -1;
    }
    if (row->sequence==0 && !*out_key) {
        free(out_meta->regions); out_meta->regions=NULL;
        diagnostic_append(c,"h264_v4l2m2m first output packet was not a keyframe\n");
        return -1;
    }
    return 1;
}
/* Submit one NV12 frame to h264_v4l2m2m and collect at most one completed
 * access unit while preserving pending frame/mask metadata across EAGAIN.
 * Returns 1 when a unit is ready in row->packet, 0 on EAGAIN warmup, -1 on error. */
static int v4l2m2m_encode_frame(struct Codec *c,struct Row *row,int protected_frame,int unprotected_claim,const struct Rect *regions,size_t count,int *out_key,size_t *out_len,struct V4l2PendingFrame *out_meta) {
    int got_unit=0;
    int64_t unit_pts=AV_NOPTS_VALUE;
    int64_t next_pts=(int64_t)row->v4l2_submitted;
    row->v4l2_idle_drains=0;
    row->staging->pts=next_pts;
    row->staging->pict_type=row->v4l2_submitted?AV_PICTURE_TYPE_NONE:AV_PICTURE_TYPE_I;
    int status=row->v4l2_ops.send_frame(row->v4l2_ops.ctx,row->staging);
    if (status==AVERROR(EAGAIN)) {
        /* Input queue full until capture drains: receive one unit first, then retry send. */
        int rx=v4l2m2m_receive_unit(c,row,out_key,&unit_pts,out_len);
        if (rx<0) return -1;
        if (rx==1) {
            if (v4l2_pending_pop(row,unit_pts,out_meta)<0) {
                diagnostic_append(c,"h264_v4l2m2m drained packet pts did not match any pending frame\n");
                return -1;
            }
            got_unit=1;
        }
        status=row->v4l2_ops.send_frame(row->v4l2_ops.ctx,row->staging);
    }
    if (status<0) {
        if (got_unit) { free(out_meta->regions); out_meta->regions=NULL; }
        diagnostic_status(c,"h264_v4l2m2m send_frame",status);
        return -1;
    }
    if (v4l2_pending_push(row,next_pts,protected_frame,unprotected_claim,regions,count)<0) {
        if (got_unit) { free(out_meta->regions); out_meta->regions=NULL; }
        diagnostic_append(c,"h264_v4l2m2m pipeline stalled (pending queue full)\n");
        return -1;
    }
    row->v4l2_submitted++;
    if (!got_unit) {
        int rx=v4l2m2m_receive_unit(c,row,out_key,&unit_pts,out_len);
        if (rx<0) return -1;
        if (rx==0) {
            if (row->v4l2_pending_count>=V4L2_MAX_PENDING) {
                diagnostic_append(c,"h264_v4l2m2m pipeline stalled without output\n");
                return -1;
            }
            return 0;
        }
        if (v4l2_pending_pop(row,unit_pts,out_meta)<0) {
            diagnostic_append(c,"h264_v4l2m2m packet pts did not match any pending frame\n");
            return -1;
        }
    }
    if (row->sequence==0 && !*out_key) {
        free(out_meta->regions); out_meta->regions=NULL;
        diagnostic_append(c,"h264_v4l2m2m first output packet was not a keyframe\n");
        return -1;
    }
    return 1;
}
/* MP-08/MP-10: visible dimensions differ from aligned VAAPI pool storage.
 * A driver/runtime failure restarts the SAME masked stream with software IDRs. */
static AVPacket *hardware_encode(struct Codec *c,struct Row *row,int h) {
    AVFrame *frame=av_frame_alloc();if(!frame)return NULL;
    int status=av_hwframe_get_buffer(row->hardware->hw_frames_ctx,frame,0);
    if(status>=0){frame->width=c->width;frame->height=h;status=av_hwframe_transfer_data(frame,row->staging,0);}
    if(status>=0){frame->pts=(int64_t)row->sequence;frame->pict_type=row->sequence?AV_PICTURE_TYPE_NONE:AV_PICTURE_TYPE_I;status=avcodec_send_frame(row->hardware,frame);}
    av_frame_free(&frame);if(status<0)return NULL;
    AVPacket *packet=av_packet_alloc();if(!packet)return NULL;
    if(avcodec_receive_packet(row->hardware,packet)<0){av_packet_free(&packet);return NULL;}return packet;
}
/* -1: unavailable, -2: unsafe lossy output (discard ALL rows), >=0: count.
 * Exact memcmp, never a hash collision, decides unchanged-row reuse. */
int cx_codec_encode(struct Codec *c,const uint8_t *source,unsigned resets,const struct Rect *regions,size_t count,struct RowResult *results) {
    if (!c || !source || !results) return -1;
    memset(c->cpu,0,sizeof(c->cpu));double at=cpu_ms();
    const uint8_t *pixels=source;
    if (count) {
        memcpy(c->masked,source,(size_t)c->width*c->height*4);cx_mask(c->masked,c->width,c->height,regions,count);mask_macroblocks(c,c->masked,regions,count);pixels=c->masked;
        for (size_t n=0;n<count;n++) for (int y=regions[n].top;y<regions[n].bottom;y++) for (int x=regions[n].left;x<regions[n].right;x++) {
            const uint8_t *p=pixels+((size_t)y*c->width+x)*4;
            if (p[0] || p[1] || p[2])return -1;
        }
    }
    c->cpu[0]+=cpu_ms()-at;
    motion_geometry(c,count>0);
    int total=0;
    for (int r=0;r<c->row_count;r++) {
        int y=cx_codec_row_y(c->height,c->row_count,r),bottom=cx_codec_row_y(c->height,c->row_count,r+1),h=bottom-y;
        const uint8_t *data=pixels+(size_t)y*c->width*4;
        size_t size=(size_t)h*c->width*4;
        struct Row *row=&c->rows[r];
        /* Whole-frame motion only receives new capture serials; the unchanged
         * shortcut (and its reference copy) serves sparse stripe rows. */
        at=cpu_ms();
        int same=c->row_count>1 && !(resets&(1u<<r)) && (row->codec||row->hardware||row->hardware_v4l2||row->openh264) && row->sequence && !memcmp(row->previous,data,size);
        c->cpu[1]+=cpu_ms()-at;
        if (same)continue;
        int protected=0;
        for (size_t n=0;n<count;n++) if (regions[n].top<bottom && regions[n].bottom>y)protected=1;
        int moved=row->width!=c->enc_width || row->height!=(c->row_count==1?c->enc_height:h);
        /* MP-08/MP-10: every stripes<->video or lease reset asks for an IDR;
         * recreating the encoder and its worker threads costs ~30-40 ms.
         * Same geometry and protection emit an in-place IDR (matching
         * Selkies/pixelflux request_idr_frame). */
        if ((resets&(1u<<r)) && (row->openh264 || row->codec) && !moved && row->protected==protected) {
            if (row->openh264 && cx_openh264_restart(row->openh264)) return -1;
            row->sequence=0;
        }
        else if ((resets&(1u<<r)) || (!row->codec&&!row->hardware&&!row->hardware_v4l2&&!row->openh264) || moved || (row->hardware_v4l2 && protected && !row->rgb)) { row_close(row);if(row_open(c,row,h,protected))return -1; }
        int v4l2_idle_drain=row->hardware_v4l2 && row->v4l2_pending_count>0 && row->previous && !memcmp(row->previous,data,size) &&
            v4l2_regions_equal(&row->v4l2_pending[row->v4l2_pending_count-1],regions,count);
        at=cpu_ms();
        if (row->hardware || row->hardware_v4l2) {
            if (!v4l2_idle_drain && (av_frame_make_writable(row->staging)<0||
                ARGBToNV12(data,c->width*4,row->staging->data[0],row->staging->linesize[0],row->staging->data[1],row->staging->linesize[1],c->width,h))) {
                diagnostic_append(c,row->hardware_v4l2?"h264_v4l2m2m staging conversion failed; restarting masked software stream\n":"h264_vaapi staging conversion failed; restarting masked software stream\n");
                for(int i=0;i<8;i++)row_close(&c->rows[i]);
                c->fallback=3;
                return cx_codec_encode(c,source,255,regions,count,results);
            }
        } else {
            uint8_t **plane=row->picture.img.plane;int *stride=row->picture.img.i_stride;
            if (c->row_count==1&&c->enc_width!=c->width) {
                if (ARGBScale(data,c->width*4,c->width,h,c->full,c->enc_width*4,c->enc_width,c->enc_height,kFilterBox)||
                    ARGBToI420(c->full,c->enc_width*4,plane[0],stride[0],plane[1],stride[1],plane[2],stride[2],c->enc_width,c->enc_height))return -1;
            } else if (ARGBToI420(data,c->width*4,plane[0],stride[0],plane[1],stride[1],plane[2],stride[2],c->width,h))return -1;
        }
        c->cpu[2]+=cpu_ms()-at;
        row->picture.i_pts=row->pts++;row->picture.i_type=row->sequence?X264_TYPE_AUTO:X264_TYPE_IDR;
        x264_nal_t *nals;int n=0,key=0; x264_picture_t out;
        at=cpu_ms();
        AVPacket *hardware_packet=NULL;int length=0;
        int from_v4l2=0;
        struct V4l2PendingFrame v4l2_meta={0};
        if(row->openh264) {length=cx_openh264_encode(row->openh264,row->picture.img.plane,row->picture.img.i_stride,row->width,row->height,row->sequence,&row->packet,&row->packet_capacity,&key);n=1;}
        else if(row->hardware_v4l2) {
            size_t v4l2_len=0;
            diagnosing=c;
            int vstatus;
            if (v4l2_idle_drain) {
                vstatus=v4l2m2m_drain_frame(c,row,&key,&v4l2_len,&v4l2_meta);
            } else {
                if (row->previous) memcpy(row->previous,data,size);
                vstatus=v4l2m2m_encode_frame(c,row,protected,c->unprotected&&!count,regions,count,&key,&v4l2_len,&v4l2_meta);
            }
            diagnosing=NULL;
            c->cpu[3]+=cpu_ms()-at;
            if(vstatus==0)continue; /* Normal V4L2 EAGAIN warmup or idle drain wait: keep hardware active. */
            if(vstatus<0){
                diagnostic_append(c,"h264_v4l2m2m encode failed; restarting masked software stream\n");
                for(int i=0;i<8;i++)row_close(&c->rows[i]);
                c->fallback=3;
                return cx_codec_encode(c,source,255,regions,count,results);
            }
            from_v4l2=1;
            length=(int)v4l2_len;
            n=1;
        }else if(row->hardware) {
            diagnosing=c;hardware_packet=hardware_encode(c,row,h);diagnosing=NULL;
            if(!hardware_packet)diagnostic_append(c,"h264_vaapi encode/transfer failed; restarting masked software stream\n");
            if(!hardware_packet){for(int i=0;i<8;i++)row_close(&c->rows[i]);c->fallback=3;return cx_codec_encode(c,source,255,regions,count,results);}
            length=hardware_packet->size;
        }else {
            if (row->offsets){mask_offsets(c,row,y,h,regions,count);row->picture.prop.quant_offsets=row->offsets;row->picture.prop.quant_offsets_free=NULL;}
            length=x264_encoder_encode(row->codec,&nals,&n,&row->picture,&out);
            if(length>0&&out.img.i_csp==X264_CSP_NV12&&out.img.i_plane==2){row->recon_y=out.img.plane[0];row->recon_uv=out.img.plane[1];row->recon_y_stride=out.img.i_stride[0];row->recon_uv_stride=out.img.i_stride[1];}
            else row->recon_y=row->recon_uv=NULL;
        }
        if(!from_v4l2)c->cpu[3]+=cpu_ms()-at;
        if (length<=0 || length>1024*1024 || (!hardware_packet&&!from_v4l2&&n<1)){free(v4l2_meta.regions);av_packet_free(&hardware_packet);return -1;}
        if (!from_v4l2 && row->packet_capacity<(size_t)length) {
            uint8_t *buffer=realloc(row->packet,length);
            if (!buffer){av_packet_free(&hardware_packet);return -1;}
            row->packet=buffer;row->packet_capacity=length;
        }
        size_t packet_offset=0;
        if(hardware_packet){memcpy(row->packet,hardware_packet->data,length);packet_offset=length;key=(hardware_packet->flags&AV_PKT_FLAG_KEY)!=0;av_packet_free(&hardware_packet);}
        else if(row->openh264||from_v4l2)packet_offset=(size_t)length;
        else for (int i=0;i<n;i++) { if(nals[i].i_payload<0 || packet_offset+nals[i].i_payload>(size_t)length)return -1;memcpy(row->packet+packet_offset,nals[i].p_payload,nals[i].i_payload);packet_offset+=nals[i].i_payload;if(nals[i].i_type==NAL_SLICE_IDR)key=1; }
        if (packet_offset!=(size_t)length){free(v4l2_meta.regions);return -1;}
        const struct Rect *guard_regions=from_v4l2?v4l2_meta.regions:regions;
        size_t guard_count=from_v4l2?v4l2_meta.region_count:count;
        int guard_unprotected=from_v4l2?v4l2_meta.unprotected_claim:(c->unprotected&&!count);
        /* MP-08/MP-10 (owner 2026-10-09): a noise IDR can exceed the
         * 45 KB recovery contract (OpenH264: its IDR budget) even at QP 51.
         * Retry once at the presenter's existing reduced geometry, then keep that geometry
         * for its delta chain. Full-resolution exact repair certifies every
         * pixel later. Protected rows retain their existing native output
         * guard and aggregate budget. Unprotected keys without a bounded
         * admitted geometry take the exact fallback. */
        int key_bound=row->openh264&&cx_openh264_key_bytes(row->openh264)>45000?cx_openh264_key_bytes(row->openh264):45000;
        if(c->row_count==1&&!guard_count&&key&&length>key_bound) {
            int retry=!guard_count&&!c->key_reduced&&!codec_hardware_active(c)&&
                c->enc_width==c->width&&
                ((c->width==1920&&c->height==1080)||(c->width==2560&&c->height==1600));
            free(v4l2_meta.regions);
            for(int i=0;i<8;i++)row_close(&c->rows[i]);
            if(retry){
                double spent[6];memcpy(spent,c->cpu,sizeof(spent));c->key_reduced=1;
                int n=cx_codec_encode(c,source,255,regions,count,results);
                for(int i=0;i<6;i++)c->cpu[i]+=spent[i];return n;
            }
            return -2;
        }
        at=cpu_ms();
        /* MP-11: unprotected rows (no rgb) only certify exact repair, so a proven
         * unprotected capture skips the decode of delta packets and marks the
         * decoder stale; keys always decode and resynchronise it. */
        int skip=guard_unprotected&&!guard_count&&!row->rgb&&!key&&row->decoder;
        int safe=1;
        if(skip)row->stale=1;
        else{safe=output_safe(row,row->packet,length,c->width,h,y,guard_regions,guard_count);if(row->decoder){c->guard_decodes++;row->stale=from_v4l2&&row->v4l2_pending_count>0?1:0;}}
        free(v4l2_meta.regions);
        c->cpu[4]+=cpu_ms()-at;
        if (safe<=0) { for(int i=0;i<8;i++)row_close(&c->rows[i]);return safe==0?-2:-1; }
        uint64_t reference=row->sequence;row->sequence++;
        if (c->row_count>1) {at=cpu_ms();memcpy(row->previous,data,size);c->cpu[5]+=cpu_ms()-at;}
        results[total++]=(struct RowResult){r,y,h,key,row->sequence,reference,row->packet,(size_t)length};
    }
    return total;
}
/* MP-08/MP-10/MP-11: exact repair may omit only pixels proved already exact.
 * Colored video reconstruction is deliberately NEVER inferred from a native
 * RGB converter: desktop/GPU rounding can differ. Limited-range neutral
 * Y=16 or Y>=235,U=V=128 clips to exact black/white for every advertised
 * limited-range color matrix. The source must itself be black/white.
 * These x264 packets set full-range=false; absent range VUI has the H.264
 * limited-range default. Lossless overlays compare their original RGB snapshot byte-for-byte.
 * The caller must bind this decoder state to DELIVERED codec revision. */
void cx_codec_repair_bounds(struct Codec *c,const uint8_t *source,const uint8_t *overlay,unsigned video_rows,int x,int y,int w,int h,int *bounds) {
    if (!bounds) return;
    if (!c || !source) {bounds[0]=x;bounds[1]=y;bounds[2]=x+w;bounds[3]=y+h;return;}
    int left=x+w,top=y+h,right=x,bottom=y;
    int scaled=c->row_count==1&&c->enc_width!=c->width;
    for (int dy=y;dy<y+h;dy++) {
        int r=0;while (r+1<c->row_count && dy>=cx_codec_row_y(c->height,c->row_count,r+1))r++;
        int row_y=cx_codec_row_y(c->height,c->row_count,r),local=dy-row_y;
        int video=(video_rows&(c->row_count==1?255:(1u<<r)))!=0;
        const struct Row *row=&c->rows[r];AVFrame *f=row->decoded;
        /* Planar decode (hardware/protected) or interleaved x264 NV12 recon. */
        const uint8_t *luma=NULL,*cb=NULL,*cr=NULL;int step=1;
        if (!scaled&&row->recon_y&&row->recon_uv&&!row->hardware&&!row->hardware_v4l2) {
            luma=row->recon_y+(size_t)local*row->recon_y_stride;cb=row->recon_uv+(size_t)(local/2)*row->recon_uv_stride;cr=cb+1;step=2;
        } else if (!scaled&&!row->stale&&f&&f->data[0]&&f->format==AV_PIX_FMT_YUV420P&&(f->color_range==AVCOL_RANGE_MPEG||f->color_range==AVCOL_RANGE_UNSPECIFIED)) {
            luma=f->data[0]+(size_t)local*f->linesize[0];cb=f->data[1]+(size_t)(local/2)*f->linesize[1];cr=f->data[2]+(size_t)(local/2)*f->linesize[2];
        }
        for (int dx=x;dx<x+w;dx++) {
            size_t offset=((size_t)dy*c->width+dx)*4;
            const uint8_t *p=source+offset;int exact=0;
            if (!video&&overlay)exact=!memcmp(p,overlay+offset,3);
            else if (video&&luma&&p[0]==p[1]&&p[1]==p[2]&&(p[0]==0||p[0]==255)) {
                exact=(p[0]?luma[dx]>=235:luma[dx]==16)&&cb[dx/2*step]==128&&cr[dx/2*step]==128;
            }
            if (!exact) {if (dx<left)left=dx;if (dy<top)top=dy;if (dx+1>right)right=dx+1;if (dy+1>bottom)bottom=dy+1;}
        }
    }
    bounds[0]=left;bounds[1]=top;bounds[2]=right;bounds[3]=bottom;
}
/* Test-only hooks for deterministic multi-frame V4L2 M2M EAGAIN and separate
 * SPS/PPS header assembly verification without requiring /dev/video* hardware. */
int cx_codec_test_eagain_code(void) { return AVERROR(EAGAIN); }
int cx_codec_test_eio_code(void) { return AVERROR(EIO); }
int64_t cx_codec_test_frame_pts(const void *frame_ptr) { return ((const AVFrame *)frame_ptr)->pts; }
int cx_codec_test_frame_is_key(const void *frame_ptr) { return ((const AVFrame *)frame_ptr)->pict_type==AV_PICTURE_TYPE_I?1:0; }
int cx_codec_test_fill_packet(void *pkt_ptr,const uint8_t *data,size_t len,int64_t pts,int key_flag) {
    AVPacket *pkt=(AVPacket *)pkt_ptr;
    if (!pkt || !data || len==0 || len>1024*1024 || av_new_packet(pkt,(int)len)<0) return -1;
    memcpy(pkt->data,data,len);
    pkt->pts=pts;
    pkt->dts=pts;
    pkt->flags=key_flag?AV_PKT_FLAG_KEY:0;
    return 0;
}
int cx_codec_test_attach_v4l2(
    struct Codec *c,
    int (*send_fn)(void *,const void *),
    int (*recv_fn)(void *,void *),
    void *ctx,
    int protected_row
) {
    if (!c || c->row_count!=1 || !send_fn || !recv_fn) return -1;
    for (int i=0;i<8;i++) row_close(&c->rows[i]);
    av_buffer_unref(&c->device);
    c->hardware_requested=1;
    c->v4l2m2m_ready=1;
    c->fallback=0;
    c->diagnostic[0]='\0';
    struct Row *row=&c->rows[0];
    row->staging=av_frame_alloc();
    if (!row->staging) return -1;
    row->staging->format=AV_PIX_FMT_NV12;
    row->staging->width=c->width;
    row->staging->height=c->height;
    if (av_frame_get_buffer(row->staging,32)<0) { row_close(row); return -1; }
    row->decoder=avcodec_alloc_context3(avcodec_find_decoder(AV_CODEC_ID_H264));
    row->decoded=av_frame_alloc();
    row->rgb=protected_row?malloc((size_t)c->width*c->height*4):NULL;
    row->previous=malloc((size_t)c->width*c->height*4);
    if (!row->decoder || !row->decoded || !row->previous || (protected_row && !row->rgb)) { row_close(row); return -1; }
    row->decoder->thread_count=1;
    if (avcodec_open2(row->decoder,NULL,NULL)<0) { row_close(row); return -1; }
    row->width=c->width;
    row->height=c->height;
    row->protected=protected_row!=0;
    row->hardware_v4l2=1;
    row->v4l2_ops.send_frame=(int (*)(void *,const AVFrame *))send_fn;
    row->v4l2_ops.receive_packet=(int (*)(void *,AVPacket *))recv_fn;
    row->v4l2_ops.ctx=ctx;
    return 0;
}
