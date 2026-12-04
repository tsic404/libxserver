#include <X11/Xlib.h>
int main(void){Display *d=XOpenDisplay(NULL); if(!d)return 1; XSync(d,False); XCloseDisplay(d); return 0;}
