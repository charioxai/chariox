#define _GNU_SOURCE
/* MP-11 (review #893 P2): actual private X server. A top-level window over
 * part of the owned window (a Chromium bubble/popup outside the capture)
 * must not receive native pointer input: the click/wheel is refused. */
#include <assert.h>
#include <unistd.h>
#include <stdio.h>
#include <X11/Xlib.h>
#include CAPTURE_SOURCE
static int presses(Display *d,Window w,struct Capture *c){
    /* MP-11: order the injector connection before reading another client's
     * event queue. XFlush alone does not establish that cross-client order. */
    int n=0;XEvent e;XSync(c->display,False);XSync(d,False);
    while(XCheckWindowEvent(d,w,ButtonPressMask,&e))n++;
    return n;
}
/* Protocol 530: the button of the single press, and the release point of a drag. */
static int pressed_button(Display *d,Window w,struct Capture *c){
    int button=0,n=0;XEvent e;XSync(c->display,False);XSync(d,False);
    while(XCheckWindowEvent(d,w,ButtonPressMask,&e)){n++;button=e.xbutton.button;}
    return n==1?button:-1;
}
/* A click where the pointer already is sends no motion: XTest reports even a zero-length move,
 * and Chromium's rAF-aligned mousemove then spends the frame the click's paint needed. */
static int motions(Display *d,Window w,struct Capture *c){
    int n=0;XEvent e;XSync(c->display,False);XSync(d,False);
    while(XCheckWindowEvent(d,w,PointerMotionMask|ButtonPressMask|ButtonReleaseMask,&e))if(e.type==MotionNotify)n++;
    return n;
}
static int released_at(Display *d,Window w,struct Capture *c,int *x,int *y){
    int n=0,motions=0;XEvent e;XSync(c->display,False);XSync(d,False);
    while(XCheckWindowEvent(d,w,ButtonReleaseMask|Button1MotionMask,&e)){
        if(e.type==MotionNotify)motions++;
        else if(e.xbutton.button==1){n++;*x=e.xbutton.x;*y=e.xbutton.y;}
    }
    return n==1?motions:-1;
}
static int button_down(Display *d){
    Window r,ch;int a,b2,e,f;unsigned mask;XSync(d,False);
    assert(XQueryPointer(d,DefaultRootWindow(d),&r,&ch,&a,&b2,&e,&f,&mask));return (mask&Button1Mask)!=0;
}
static void pointer_at(Display *d,int *x,int *y){
    Window r,ch;int e,f;unsigned mask;XSync(d,False);assert(XQueryPointer(d,DefaultRootWindow(d),&r,&ch,x,y,&e,&f,&mask));
}
int main(void) {
    Display *d=XOpenDisplay(NULL);assert(d);
    Window w=XCreateSimpleWindow(d,DefaultRootWindow(d),0,0,128,128,0,0,0xffffff);
    unsigned long pid=getpid();XChangeProperty(d,w,XInternAtom(d,"_NET_WM_PID",False),XA_CARDINAL,32,PropModeReplace,(unsigned char*)&pid,1);
    XSelectInput(d,w,ButtonPressMask);XMapWindow(d,w);XSync(d,False);
    XSetWindowAttributes a={.override_redirect=True};
    Window popup=XCreateWindow(d,DefaultRootWindow(d),60,60,40,40,0,CopyFromParent,InputOutput,CopyFromParent,CWOverrideRedirect,&a);
    XSelectInput(d,popup,ButtonPressMask);XMapRaised(d,popup);XSync(d,False);
    struct Capture *c=cx_capture_open(pid,128,128);assert(c);
    assert(cx_capture_click(c,10,10)==0);assert(presses(d,w,c)==1);
    assert(cx_capture_click(c,70,70)==1);assert(presses(d,popup,c)==0);assert(presses(d,w,c)==0);
    assert(cx_capture_wheel(c,70,70,0,1)==1);assert(presses(d,popup,c)==0);
    assert(cx_capture_wheel(c,10,10,0,1)==0);assert(presses(d,w,c)==1); /* one notch: one button-5 press */
    /* Protocol 530: middle and right buttons, and a drag that may not end under a foreign window. */
    XSelectInput(d,w,ButtonPressMask|ButtonReleaseMask|Button1MotionMask);XSync(d,False);
    assert(cx_capture_button(c,10,10,2)==0);assert(pressed_button(d,w,c)==2);
    assert(cx_capture_button(c,10,10,3)==0);assert(pressed_button(d,w,c)==3);
    assert(cx_capture_button(c,10,10,4)==-1&&cx_capture_button(c,10,10,0)==-1);assert(pressed_button(d,w,c)==-1);
    { int x=0,y=0;released_at(d,w,c,&x,&y);
      assert(cx_capture_drag(c,10,10,70,70)==1);assert(pressed_button(d,w,c)==-1);
      assert(cx_capture_drag(c,10,10,50,20)==0);assert(released_at(d,w,c,&x,&y)>=4);assert(x==50&&y==20);assert(presses(d,w,c)==1); }
    XSelectInput(d,w,PointerMotionMask|ButtonPressMask|ButtonReleaseMask);XSync(d,False);
    assert(cx_capture_click(c,20,30)==0);assert(motions(d,w,c)>=1);
    assert(cx_capture_click(c,20,30)==0);assert(motions(d,w,c)==0);
    assert(cx_capture_wheel(c,20,30,0,1)==0);assert(motions(d,w,c)==0);
    XSelectInput(d,w,ButtonPressMask);XSync(d,False);
    XUnmapWindow(d,popup);XSync(d,False);
    assert(cx_capture_click(c,70,70)==0);assert(presses(d,w,c)==1);
    /* Row 1448: a held button. Down at the place, moves clamped to the picture, up at the finger. */
    XSelectInput(d,w,PointerMotionMask|ButtonPressMask|ButtonReleaseMask);XSync(d,False);
    { int x=0,y=0;
      assert(cx_capture_press_move(c,1,1)==-1&&cx_capture_let_go(c,1,1,0)==-1); /* nothing held */
      assert(cx_capture_press(c,20,40)==0);assert(button_down(d));assert(presses(d,w,c)==1);
      assert(cx_capture_press(c,20,40)==-1&&cx_capture_click(c,20,40)==-1&&cx_capture_drag(c,1,1,9,9)==-1);assert(presses(d,w,c)==0);
      assert(cx_capture_press_move(c,50,45)==0&&cx_capture_press_move(c,-9,999)==0);
      assert(cx_capture_let_go(c,30,50,0)==0);assert(!button_down(d));
      assert(released_at(d,w,c,&x,&y)>=2);assert(x==30&&y==50);
      assert(cx_capture_let_go(c,30,50,0)==-1); /* a second up does nothing */
      /* Let go away: same x, far from the place; the window is the whole screen's lower part here, so the farther edge. */
      assert(cx_capture_press(c,20,40)==0&&cx_capture_let_go(c,20,40,1)==0);assert(!button_down(d));
      int far=DisplayHeight(d,DefaultScreen(d))-1;pointer_at(d,&x,&y);assert(x==20&&y==far);
      /* A capture that ends lets go of its button. */
      assert(cx_capture_press(c,20,40)==0);assert(button_down(d));cx_capture_close(c);assert(!button_down(d));
      /* A killed one could not: the next input of another capture lets go first, and is itself whole. */
      c=cx_capture_open(pid,128,128);assert(c);
      XTestFakeButtonEvent(d,1,True,CurrentTime);XSync(d,False);assert(button_down(d));
      assert(cx_capture_click(c,20,40)==0);XSync(c->display,False);assert(!button_down(d)); }
    cx_capture_close(c);XDestroyWindow(d,popup);XDestroyWindow(d,w);XCloseDisplay(d);
    puts("MP-11 native pointer input reaches only the uncovered owned window");
}
