/* MP-08/MP-10: a page IDR spends its budget and the unchanged picture then
 * refines at the negotiated rate. Built against the production encoder source. */
#include <stddef.h>
int cx_codec_release_dir(char *out, size_t size) { (void)out; (void)size; return -1; }
#include "openh264.c"
#include <assert.h>
#include <stdio.h>

int main(void) {
    const int width=1920,height=1080,bitrate=8000000,frames=60;
    if (!cx_openh264_available()) {puts("MP-08/MP-10 OpenH264 runtime missing");return 2;}
    /* A text page: white, with lines of glyph-sized ink boxes. */
    uint8_t *y=malloc((size_t)width*height),*u=malloc((size_t)width*height/4),*v=malloc((size_t)width*height/4);
    assert(y&&u&&v);
    memset(y,235,(size_t)width*height);memset(u,128,(size_t)width*height/4);memset(v,128,(size_t)width*height/4);
    uint32_t seed=7;
    for (int line=40;line+12<height;line+=26) for (int x=240;x+8<1240;x+=9) {
        seed=seed*1103515245+12345;
        if ((seed>>16)%7==0) continue;
        int glyph=4+(seed>>8)%5;
        /* Two stems and a bar, like a letter. */
        for (int r=0;r<10;r++) for (int c=0;c<glyph;c++) if (c==0||c==glyph-1||r==4+(seed>>12)%3) y[(size_t)(line+r)*width+x+c]=16;
    }
    uint8_t *planes[3]={y,u,v};int strides[3]={width,width/2,width/2};
    double model[2]={0.02,0.02};
    struct Encoder *h=cx_openh264_open(width,height,bitrate,1,0,model);
    assert(h);
    /* V4: in-loop deblocking enabled; V5-A: explicit BT.709 primaries/TRC + SMPTE170M (BT.601) matrix VUI. */
    assert(h->p.iLoopFilterDisableIdc==0);
    const SSpatialLayerConfig *sl=&h->p.sSpatialLayers[0];
    assert(sl->bVideoSignalTypePresent==true&&sl->uiVideoFormat==VF_UNDEF&&sl->bFullRange==false);
    assert(sl->bColorDescriptionPresent==true&&sl->uiColorPrimaries==CP_BT709&&sl->uiTransferCharacteristics==TRC_BT709&&sl->uiColorMatrix==CM_SMPTE170M);
    uint8_t *packet=NULL;size_t capacity=0,total=0;int key=0,idr_qp=0,refined_at=-1,idr_bytes=0;
    for (int n=0;n<frames;n++) {
        int length=cx_openh264_encode(h,planes,strides,width,height,(uint64_t)n,&packet,&capacity,&key);
        assert(length>0);
        assert(key==(n==0));
        total+=length;
        if (!n) {idr_qp=h->qp;idr_bytes=length;}
        if (refined_at<0&&h->qp<=30) refined_at=n;
    }
    const double frame_bytes=bitrate/60./8;
    printf("MP-08/MP-10 page IDR qp=%d bytes=%d bound=%d refined_at=%d total=%zu budget=%.0f\n",
        idr_qp,idr_bytes,cx_openh264_key_bytes(h),refined_at,total,(CX_IDR_FRAMES+frames)*frame_bytes);fflush(stdout);
    /* The IDR is not the QP 51 a 1.5-frame VBV forced, and it stays within the key bound. */
    assert(idr_qp<CX_QP_MAX&&idr_bytes<=cx_openh264_key_bytes(h));
    /* The unchanged picture refines to QP 30 within 12 frames (200 ms at 60 fps)... */
    assert(refined_at>0&&refined_at<=12);
    /* ...and the whole run stays within the IDR budget plus the rate, with one frame of slack. */
    assert(total<=(CX_IDR_FRAMES+frames+1)*frame_bytes);
    cx_openh264_close(h);
    /* A key of the old (blank) window followed by the new document's paint: the paint gets the budget instead. */
    uint8_t *blank=malloc((size_t)width*height);assert(blank);memset(blank,235,(size_t)width*height);
    uint8_t *blank_planes[3]={blank,u,v};
    h=cx_openh264_open(width,height,bitrate,1,0,model);assert(h);
    assert(cx_openh264_encode(h,blank_planes,strides,width,height,0,&packet,&capacity,&key)>0&&key);
    int painted=cx_openh264_encode(h,planes,strides,width,height,1,&packet,&capacity,&key);
    printf("MP-08/MP-10 first paint after a blank key qp=%d bytes=%d\n",h->qp,painted);fflush(stdout);
    assert(painted>0&&!key&&h->qp<CX_QP_MAX);
    cx_openh264_close(h);
    /* A page that settles in steps: a key of the blank window, a header paints first, then the laid-out page
     * (its background and text: every macroblock changes) half a second later. The layout gets a budget too. */
    uint8_t *header=malloc((size_t)width*height),*layout=malloc((size_t)width*height);assert(header&&layout);
    memcpy(header,blank,(size_t)width*height);memset(header,16,(size_t)width*48);
    for (size_t i=0;i<(size_t)width*height;i++) layout[i]=y[i]==235?220:y[i];
    memset(layout,16,(size_t)width*48);
    uint8_t *header_planes[3]={header,u,v},*layout_planes[3]={layout,u,v};
    h=cx_openh264_open(width,height,bitrate,1,0,model);assert(h);
    assert(cx_openh264_encode(h,blank_planes,strides,width,height,0,&packet,&capacity,&key)>0&&key);
    for (int n=1;n<30;n++) assert(cx_openh264_encode(h,header_planes,strides,width,height,(uint64_t)n,&packet,&capacity,&key)>0&&!key);
    int settled=cx_openh264_encode(h,layout_planes,strides,width,height,30,&packet,&capacity,&key);
    printf("MP-08/MP-10 settled layout after a header qp=%d bytes=%d\n",h->qp,settled);fflush(stdout);
    assert(settled>0&&!key&&h->qp<=idr_qp+2);
    cx_openh264_close(h);
    /* V4: sustained dense full-page scroll never collapses to QP 51 (VBV fill floor). */
    uint8_t *scrolled=malloc((size_t)width*height);assert(scrolled);
    uint8_t *scroll_planes[3]={scrolled,u,v};
    double scroll_model[2]={0.02,0.02};
    h=cx_openh264_open(width,height,bitrate,1,0,scroll_model);assert(h);
    int scroll_max_qp=0;
    for (int n=0;n<45;n++) {
        int shift=(n*16)%height;
        size_t tail=(size_t)(height-shift)*width;
        memcpy(scrolled,y+(size_t)shift*width,tail);
        if (shift) memcpy(scrolled+tail,y,(size_t)shift*width);
        int len=cx_openh264_encode(h,scroll_planes,strides,width,height,(uint64_t)n,&packet,&capacity,&key);
        assert(len>0&&key==(n==0));
        if (h->qp>scroll_max_qp) scroll_max_qp=h->qp;
    }
    printf("V4 sustained dense scroll max_qp=%d\n",scroll_max_qp);fflush(stdout);
    assert(scroll_max_qp<CX_QP_MAX);
    cx_openh264_close(h);
    /* V4: sustained moderate motion descends below old CX_MOTION_QP_MIN=30 down to 24. */
    double anim_model[2]={0.02,0.02};
    h=cx_openh264_open(width,height,bitrate,1,0,anim_model);assert(h);
    int anim_min_qp=CX_QP_MAX;
    for (int n=0;n<30;n++) {
        memset(scrolled,235,(size_t)width*height);
        int box_x=100+(n*16)%400;
        for (int r=100;r<260;r++) memset(scrolled+(size_t)r*width+box_x,40,160);
        int len=cx_openh264_encode(h,scroll_planes,strides,width,height,(uint64_t)n,&packet,&capacity,&key);
        assert(len>0&&key==(n==0));
        if (n>=10&&h->qp<anim_min_qp) anim_min_qp=h->qp;
    }
    printf("V4 sustained motion min_qp=%d (floor=%d)\n",anim_min_qp,CX_MOTION_QP_MIN);fflush(stdout);
    assert(anim_min_qp<=24);
    cx_openh264_close(h);free(scrolled);free(packet);free(blank);free(header);free(layout);free(y);free(u);free(v);
    puts("MP-08/MP-10 OpenH264 page IDR budget and refinement PASS");
    return 0;
}
