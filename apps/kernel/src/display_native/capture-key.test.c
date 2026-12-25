#define _GNU_SOURCE
/* Row 2099: actual private X server with the keymap the browser runs with. Each printable character goes in as the caller
 * sends it, without a Shift of its own: the capture adds the Shift its key needs. "<" sits on two keys there. */
#include <assert.h>
#include <unistd.h>
#include <stdio.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include CAPTURE_SOURCE
/* The characters the window got since the last look. */
static int typed(Display *d,Window w,struct Capture *c,char *out,int size){
    int n=0;XEvent e;XSync(c->display,False);XSync(d,False);
    while(XCheckWindowEvent(d,w,KeyPressMask,&e)){
        char text[8];KeySym sym;int k=XLookupString(&e.xkey,text,sizeof(text),&sym,NULL);
        for(int i=0;i<k&&n<size-1;i++)out[n++]=text[i];
    }
    out[n]=0;return n;
}
int main(void){
    Display *d=XOpenDisplay(NULL);assert(d);
    Window w=XCreateSimpleWindow(d,DefaultRootWindow(d),0,0,128,128,0,0,0xffffff);
    long pid=getpid();
    XChangeProperty(d,w,XInternAtom(d,"_NET_WM_PID",False),XA_CARDINAL,32,PropModeReplace,(unsigned char *)&pid,1);
    XSelectInput(d,w,KeyPressMask|StructureNotifyMask);XMapRaised(d,w);
    for(XEvent e;;){XNextEvent(d,&e);if(e.type==MapNotify)break;}
    struct Capture *c=cx_capture_open(pid,128,128);assert(c);
    char got[16];int wrong=0,n=0;
    for(int ch=0x21;ch<0x7f;ch++,n++){
        assert(cx_capture_key(c,(unsigned long)ch,0)==0);
        if(typed(d,w,c,got,sizeof(got))!=1||got[0]!=ch){fprintf(stderr,"%c arrived as %s\n",ch,got);wrong++;}
    }
    assert(!wrong);
    cx_capture_close(c);XDestroyWindow(d,w);XCloseDisplay(d);
    printf("%d characters arrive as typed\n",n);
}
