#define _GNU_SOURCE
/* Row 1363: the X server writes a film's picture into the screen program's memory, the only copy of it. */
#include <assert.h>
#include <sys/mman.h>
#include CAPTURE_SOURCE
#define PICTURE (64*64*4)
int main(void) {
    Display *d=XOpenDisplay(NULL);assert(d);
    Window w=XCreateSimpleWindow(d,DefaultRootWindow(d),0,0,128,160,0,0,0xffffff);
    unsigned long pid=getpid();
    XChangeProperty(d,w,XInternAtom(d,"_NET_WM_PID",False),XA_CARDINAL,32,PropModeReplace,(unsigned char*)&pid,1);
    XMapWindow(d,w);XSync(d,False);
    GC gc=XCreateGC(d,w,0,NULL);
    XSetForeground(d,gc,0x0000ff);XFillRectangle(d,w,gc,0,0,128,160);XSync(d,False);
    struct Capture *page=cx_capture_open_region(pid,128,160,16,48,64,64);assert(page);
    static uint8_t slot[PICTURE],own[PICTURE];int bounds[4];
    assert(cx_capture_read(page,slot,bounds)==1);
    memcpy(own,page->image->data,PICTURE);

    int memory=memfd_create("film",MFD_CLOEXEC);assert(memory>=0&&!ftruncate(memory,3*PICTURE));
    uint8_t *pool=mmap(NULL,3*PICTURE,PROT_READ|PROT_WRITE,MAP_SHARED,memory,0);assert(pool!=MAP_FAILED);
    memset(pool,7,3*PICTURE);
    assert(cx_capture_read_film(page,pool,NULL)==-1); /* nothing is shared yet */
    assert(cx_capture_film_attach(page,memory,pool)==1);
    assert(fcntl(memory,F_GETFD)>=0); /* the file stays ours */
    XSetForeground(d,gc,0x00ff00);XFillRectangle(d,w,gc,16,48,64,64);XSync(d,False);
    assert(cx_capture_read_film(page,pool+PICTURE,NULL)==1);
    for(int i=0;i<PICTURE;i+=4)assert(pool[PICTURE+i]==0&&pool[PICTURE+i+1]==255&&pool[PICTURE+i+2]==0);
    for(int i=0;i<PICTURE;i++)assert(pool[i]==7&&pool[2*PICTURE+i]==7); /* its neighbours are untouched */
    /* No second copy: the worker's own readback memory never saw this picture. */
    assert(!memcmp(own,page->image->data,PICTURE));
    assert(cx_capture_read_film(page,pool,pool+PICTURE)==0);
    XSetForeground(d,gc,0xff0000);XFillRectangle(d,w,gc,79,111,1,1);XSync(d,False);
    assert(cx_capture_read_film(page,pool,pool+PICTURE)==1);
    /* The encoded stream goes on from its own last picture. */
    assert(page->last==slot&&cx_capture_read(page,slot,bounds)==1);

    /* A new film replaces the memory; without one nothing is read. */
    assert(cx_capture_film_attach(page,memory,pool)==1);
    assert(cx_capture_read_film(page,pool,NULL)==1);
    cx_capture_film_detach(page);cx_capture_film_detach(page);
    assert(cx_capture_read_film(page,pool,NULL)==-1);
    assert(cx_capture_film_attach(page,-1,pool)==0);
    assert(cx_capture_film_attach(page,memory,pool)==1);
    XResizeWindow(d,w,128,161);XSync(d,False);
    assert(cx_capture_read_film(page,pool,NULL)==-1);
    cx_capture_close(page);
    XFreeGC(d,gc);XDestroyWindow(d,w);XCloseDisplay(d);
    puts("Row 1363 film picture in one copy PASS");
}
