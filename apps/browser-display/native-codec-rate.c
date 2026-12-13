/* MP-08/MP-10: audit bitrate arguments at the real runtime encoder seam. */
#include <assert.h>
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <libavcodec/avcodec.h>
#include <libyuv/convert_argb.h>
#include <libyuv/row.h>
struct Rect {int left,top,right,bottom;};
struct RowResult {int row,y,height,key;uint64_t sequence,reference;const uint8_t *bytes;size_t length;};
const char *cx_codec_decoder_library(void);
void *cx_codec_open(int,int,int,int,int);
void cx_codec_close(void *);
int cx_codec_openh264(void *);
int cx_codec_reduced(void *);
int cx_codec_encode(void *,const uint8_t *,unsigned,const struct Rect *,size_t,struct RowResult *);
int cx_codec_rate(void *,int);
int cx_codec_refining(void *);
void cx_codec_repair_bounds(void *,const uint8_t *,const uint8_t *,unsigned,int,int,int,int,int *);
void *cx_openh264_open(int,int,int,int,int,double *);
int cx_openh264_rate(void *,int);
static int expected,expected_rows=1,expected_max_qp,opens,retunes;
static struct {void *encoder;int height;} opened[128];
static int expected_row_rate(int height) {return expected_rows==1?expected:(int)((double)expected*expected_rows*height/800/1000)*1000;}
void *audited_openh264_open(int width,int height,int bitrate,int threads,int max_qp,double *model) {
    printf("MP-08/MP-10 open bitrate=%d expected=%d\n",bitrate,expected);fflush(stdout);
    assert(bitrate==expected_row_rate(height)&&max_qp==expected_max_qp);
    void *encoder=cx_openh264_open(width,height,bitrate,threads,max_qp,model);
    assert(opens<128);opened[opens].encoder=encoder;opened[opens++].height=height;
    return encoder;
}
int audited_openh264_rate(void *encoder,int bitrate) {
    printf("MP-08/MP-10 retune bitrate=%d expected=%d\n",bitrate,expected);fflush(stdout);
    int index=opens-1;while(index>=0&&opened[index].encoder!=encoder)index--;
    assert(index>=0&&bitrate==expected_row_rate(opened[index].height));retunes++;
    return cx_openh264_rate(encoder,bitrate);
}
static void clipped_white_is_exact(void) {
    /* MP-08/MP-10/MP-11: limited-range neutral white clips identically in
     * the supported SD, HD and UHD conversion matrices. Never certify grey
     * source pixels or non-neutral chroma from this proof. */
    const struct YuvConstants *matrices[]={&kYuvI601Constants,&kYuvH709Constants,&kYuv2020Constants};
    uint8_t y[4],u=128,v=128,rgb[16];
    for (int luma=235;luma<=255;luma++) for (int m=0;m<3;m++) {
        memset(y,luma,sizeof(y));
        assert(!I420ToARGBMatrix(y,2,&u,1,&v,1,rgb,8,matrices[m],2,2));
        for (int i=0;i<16;i++) assert(rgb[i]==255);
    }
}
/* MP-08/MP-10: a full-page change (theme switch) must fit x264's VBV of 1.5
 * frames at the negotiated rate (row_vbv), with margin for the prediction:
 * OpenH264's own RC sent 4x that and delayed every click echo. */
static void full_page_change_fits_vbv(void) {
    /* P2: an IDR may spend OpenH264's 5-frame budget; every later frame fits the 1.5-frame VBV. */
    const int width=1280,height=800,rate=8000000;const size_t bound=rate/60*3/2/8*3/2,key_bound=rate/60*5/8*5/4;
    unsigned char *light=malloc(width*height*4),*dark=malloc(width*height*4);
    srand(7);memset(light,255,width*height*4);
    /* An article column: lines of words, Wikipedia-like activity. */
    for (int line=120;line+12<height;line+=26) for (int x=300;x<1100;) {
        int glyph=4+rand()%7;
        /* Text-like glyphs: two stems and a bar. */
        int bar=line+rand()%12;
        for (int y=line;y<line+12;y++) for (int dx=0;dx<glyph;dx++) if (dx==0||dx==glyph-1||y==bar) memset(light+((size_t)y*width+x+dx)*4,32,3);
        x+=glyph+(rand()%5?1:6);
    }
    for (int i=0;i<width*height*4;i++) dark[i]=i%4==3?255:255-light[i];
    for (int rows=1;rows<=8;rows+=7) {
        struct RowResult result[8];expected_rows=rows;expected=rate/rows;expected_max_qp=0;
        void *codec=cx_codec_open(width,height,rate,rows,0);assert(codec&&cx_codec_openh264(codec));
        int n=cx_codec_encode(codec,light,255,NULL,0,result);assert(n==rows);
        const unsigned char *frames[]={dark,light,dark};
        for (int f=0;f<3;f++) {
            /* The first change is a reset (pipeline mode flip): fresh IDRs. */
            n=cx_codec_encode(codec,frames[f],f?0:255,NULL,0,result);assert(n==rows);
            /* Infinite GOP: a full-page change is never an IDR unless reset. */
            for (int r=0;r<n;r++) assert(f?!result[r].key:result[r].key);
            size_t total=0;for (int r=0;r<n;r++) total+=result[r].length;
            printf("MP-08/MP-10 full-page change rows=%d frame=%d bytes=%zu bound=%zu\n",rows,f,total,f?bound:key_bound);fflush(stdout);
            assert(total<=(f?bound:key_bound));
        }
        if (rows==1) {
            /* P2: the coarse whole frame asks for unchanged readbacks; they refine it to the QP floor and stop. */
            int refinements=0;
            while (cx_codec_refining(codec)&&refinements<40) {assert(cx_codec_encode(codec,frames[2],0,NULL,0,result)==1&&!result[0].key);refinements++;}
            printf("MP-08/MP-10 refinement frames to the QP floor: %d\n",refinements);fflush(stdout);
            assert(refinements>0&&refinements<40&&!cx_codec_refining(codec));
        } else assert(!cx_codec_refining(codec));
        cx_codec_close(codec);
    }
    free(light);free(dark);puts("MP-08/MP-10 OpenH264 full-page change fits the x264 VBV PASS");
}
/* MP-08/MP-10: a pipeline reset (every stripes<->video switch) restarts the
 * same OpenH264 encoder with an IDR carrying its parameter sets; recreating
 * it cost more than the IDR. */
static void reset_restarts_without_reopening(void) {
    const int width=1280,height=800;unsigned char *pixels=malloc(width*height*4);
    for (int rows=1;rows<=8;rows+=7) {
        struct RowResult result[8];expected_rows=rows;expected=8000000/rows;expected_max_qp=0;
        void *codec=cx_codec_open(width,height,8000000,rows,0);assert(codec);
        for (int f=0;f<3;f++) {
            memset(pixels,f*90,width*height*4);
            int before=opens,n=cx_codec_encode(codec,pixels,255,NULL,0,result);assert(n==rows);
            assert(f==0?opens==before+rows:opens==before);
            for (int r=0;r<n;r++) {
                int sps=0;for (size_t i=0;i+3<result[r].length;i++) sps|=!result[r].bytes[i]&&!result[r].bytes[i+1]&&result[r].bytes[i+2]==1&&(result[r].bytes[i+3]&31)==7;
                assert(result[r].key&&result[r].sequence==1&&sps);
            }
        }
        cx_codec_close(codec);
    }
    free(pixels);puts("MP-08/MP-10 OpenH264 reset restarts the encoder with an IDR PASS");
}
/* MP-08/MP-10: the recovery key stays within the IDR budget even for noise. The
 * presenter already admits 1280x720 motion on a 1920x1080 exact canvas. */
static void noisy_recovery_key_fits(void) {
  for (int size=0;size<2;size++) {
    const int width=size?2560:1920,height=size?1600:1080;
    uint8_t *pixels=malloc((size_t)width*height*4);assert(pixels);
    uint32_t noise=17;
    for (int n=0;n<width*height;n++) {
        noise^=noise<<13;noise^=noise>>17;noise^=noise<<5;
        pixels[n*4]=noise;pixels[n*4+1]=noise>>8;pixels[n*4+2]=noise>>16;pixels[n*4+3]=255;
    }
    expected_rows=1;expected=8000000;expected_max_qp=0;
    void *codec=cx_codec_open(width,height,expected,1,0);assert(codec);
    const char *output=getenv("CHARIOX_NATIVE_CODEC_PACKET_DIR");FILE *stream=NULL;
    if(output) {char name[4096];assert(snprintf(name,sizeof(name),"%s/noise-%d.h264",output,width)<sizeof(name));stream=fopen(name,"wb");assert(stream);}
    for (int f=0;f<3;f++) {
        struct RowResult result[8];
        int n=cx_codec_encode(codec,pixels,255,NULL,0,result);assert(n==1);
        /* OpenH264's IDR budget: 1.25 x 5 frames of 8 Mbit/s at 60 fps. */
        const size_t bound=104166;
        printf("MP-08/MP-10 noisy recovery key width=%d bytes=%zu bound=%zu reduced=%d\n",width,result[0].length,bound,cx_codec_reduced(codec));fflush(stdout);
        assert(result[0].key&&result[0].sequence==1&&result[0].length<=bound);
        assert(cx_codec_reduced(codec));
        if(stream)assert(fwrite(result[0].bytes,1,result[0].length,stream)==result[0].length);
        /* No native pixel may be certified from the scaled reference. */
        int bounds[4];cx_codec_repair_bounds(codec,pixels,NULL,255,0,0,width,height,bounds);
        assert(bounds[0]==0&&bounds[1]==0&&bounds[2]==width&&bounds[3]==height);
        n=cx_codec_encode(codec,pixels,0,NULL,0,result);assert(n==1);
        assert(!result[0].key&&result[0].sequence==2&&result[0].reference==1&&cx_codec_reduced(codec));
        if(stream)assert(fwrite(result[0].bytes,1,result[0].length,stream)==result[0].length);
    }
    if(stream)assert(!fclose(stream));
    cx_codec_close(codec);free(pixels);
  }
}
static void check_vui_bt601(const char *label, const uint8_t *bytes, size_t length) {
    void *lavc=dlopen(cx_codec_decoder_library(),RTLD_NOW|RTLD_LOCAL);assert(lavc);
    const AVCodec *(*find_dec)(enum AVCodecID)=dlsym(lavc,"avcodec_find_decoder");
    AVCodecContext *(*alloc_ctx)(const AVCodec *)=dlsym(lavc,"avcodec_alloc_context3");
    int (*open2)(AVCodecContext *,const AVCodec *,AVDictionary **)=dlsym(lavc,"avcodec_open2");
    void (*free_ctx)(AVCodecContext **)=dlsym(lavc,"avcodec_free_context");
    int (*send_pkt)(AVCodecContext *,const AVPacket *)=dlsym(lavc,"avcodec_send_packet");
    int (*recv_frm)(AVCodecContext *,AVFrame *)=dlsym(lavc,"avcodec_receive_frame");
    AVPacket *(*pkt_alloc)(void)=dlsym(lavc,"av_packet_alloc");
    void (*pkt_free)(AVPacket **)=dlsym(lavc,"av_packet_free");
    AVFrame *(*frm_alloc)(void)=dlsym(lavc,"av_frame_alloc");
    void (*frm_free)(AVFrame **)=dlsym(lavc,"av_frame_free");
    assert(find_dec&&alloc_ctx&&open2&&free_ctx&&send_pkt&&recv_frm&&pkt_alloc&&pkt_free&&frm_alloc&&frm_free);
    AVCodecContext *dec=alloc_ctx(find_dec(AV_CODEC_ID_H264));assert(dec);
    assert(open2(dec,NULL,NULL)==0);
    AVPacket *pkt=pkt_alloc();AVFrame *frm=frm_alloc();assert(pkt&&frm);
    pkt->data=(uint8_t*)bytes;pkt->size=(int)length;
    assert(send_pkt(dec,pkt)==0&&recv_frm(dec,frm)==0);
    printf("V5-A %s VUI prim=%d trc=%d spc=%d range=%d\n",label,frm->color_primaries,frm->color_trc,frm->colorspace,frm->color_range);fflush(stdout);
    assert(frm->color_primaries==AVCOL_PRI_BT709&&frm->color_trc==AVCOL_TRC_BT709&&frm->colorspace==AVCOL_SPC_SMPTE170M&&frm->color_range==AVCOL_RANGE_MPEG);
    frm_free(&frm);pkt_free(&pkt);free_ctx(&dec);
}
int main(int argc,char **argv) {
    if(argc==2) {
        void *codec=cx_codec_open(64,64,1000000,1,0);
        if(!strcmp(argv[1],"missing")) {
            assert(!codec);puts("MP-08/MP-10 missing OpenH264 does not opt into x264 PASS");
        } else {
            assert(!strcmp(argv[1],"x264")&&codec&&!cx_codec_openh264(codec));
            uint8_t pixels[64*64*4];memset(pixels,255,sizeof(pixels));struct RowResult result[8];
            assert(cx_codec_encode(codec,pixels,255,NULL,0,result)==1);
            check_vui_bt601("x264",result[0].bytes,result[0].length);
            cx_codec_close(codec);
            puts("MP-08/MP-10 explicit runtime x264 opt-in PASS");
        }
        return 0;
    }
    clipped_white_is_exact();
    const int width=1280,height=800;unsigned char *pixels=malloc(width*height*4);
    memset(pixels,255,width*height*4);
    for(int rows=1;rows<=8;rows+=7) {
        struct RowResult result[8];expected_rows=rows;expected=8000000/rows;
        void *codec=cx_codec_open(width,height,8000000,rows,0);assert(codec&&cx_codec_openh264(codec));
        assert(cx_codec_encode(codec,pixels,255,NULL,0,result)==rows);
        if (rows==1) {
            int bounds[4];cx_codec_repair_bounds(codec,pixels,NULL,255,0,0,128,128,bounds);
            assert(bounds[0]>=bounds[2]);
            pixels[0]=254;cx_codec_repair_bounds(codec,pixels,NULL,255,0,0,128,128,bounds);
            assert(bounds[0]==0&&bounds[1]==0&&bounds[2]==1&&bounds[3]==1);
            pixels[0]=255;
        }
        expected=4000000/rows;assert(cx_codec_rate(codec,4000000)==0);
        pixels[0]^=1;assert(cx_codec_encode(codec,pixels,0,NULL,0,result)>=0);
        cx_codec_close(codec);
    }
    /* A reduced unprotected stream has no native reconstruction certificate.
     * The OpenH264 decoder must not reject its negotiated 1280x720 geometry. */
    free(pixels);pixels=malloc(1920*1080*4);memset(pixels,255,1920*1080*4);
    expected_rows=1;expected=8000000;void *scaled=cx_codec_open(1920,1080,8000000,1,1);assert(scaled);
    for(int n=0;n<3;n++) {
        struct RowResult result[8];pixels[n*4]=0;
        assert(cx_codec_encode(scaled,pixels,n?0:255,NULL,0,result)==1);
        int bounds[4];cx_codec_repair_bounds(scaled,pixels,NULL,255,0,0,1920,1080,bounds);
        assert(bounds[0]==0&&bounds[1]==0&&bounds[2]==1920&&bounds[3]==1080);
    }
    struct RowResult protected_result[8];struct Rect region={100,100,160,160};
    expected_max_qp=36;
    assert(cx_codec_encode(scaled,pixels,0,&region,1,protected_result)==1);
    assert(!cx_codec_reduced(scaled));
    expected_max_qp=0;
    assert(cx_codec_encode(scaled,pixels,0,NULL,0,protected_result)==1);
    assert(cx_codec_reduced(scaled));
    cx_codec_close(scaled);assert(opens==12&&retunes==9);free(pixels);puts("MP-08/MP-10 runtime OpenH264 rate contract PASS");
    /* V5-A: OpenH264 emits BT.709 primaries/TRC + SMPTE170M (BT.601) matrix + MPEG range VUI. */
    {
        uint8_t solid[64*64*4];
        for (int i=0;i<64*64;i++) { solid[i*4]=0; solid[i*4+1]=0; solid[i*4+2]=255; solid[i*4+3]=255; }
        expected_rows=1;expected=2000000;
        void *vc=cx_codec_open(64,64,2000000,1,0);assert(vc);
        struct RowResult rr[8];
        assert(cx_codec_encode(vc,solid,255,NULL,0,rr)==1&&rr[0].length>0);
        check_vui_bt601("openh264",rr[0].bytes,rr[0].length);
        cx_codec_close(vc);
        puts("V5-A OpenH264 BT.601/BT.709 VUI PASS");
    }
    full_page_change_fits_vbv();
    reset_restarts_without_reopening();
    noisy_recovery_key_fits();
}
