#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <cairo.h>
#include <cairo-xlib.h>
#include <unistd.h>

int main(void) {
    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) return 1;
    int scr = DefaultScreen(dpy);
    Window win = XCreateSimpleWindow(dpy, RootWindow(dpy, scr),
                                     10, 10, 320, 240, 0,
                                     BlackPixel(dpy, scr), WhitePixel(dpy, scr));
    XStoreName(dpy, win, "probe-cairo");
    XSelectInput(dpy, win, ExposureMask | StructureNotifyMask);
    XMapWindow(dpy, win);
    XFlush(dpy);
    usleep(200000);
    cairo_surface_t *surface = cairo_xlib_surface_create(
        dpy, win, DefaultVisual(dpy, scr), 320, 240);
    cairo_t *cr = cairo_create(surface);
    cairo_set_source_rgb(cr, 0.2, 0.7, 0.3);
    cairo_paint(cr);
    cairo_set_source_rgb(cr, 0.8, 0.1, 0.4);
    cairo_arc(cr, 160, 120, 70, 0, 2 * 3.14159265358979);
    cairo_fill(cr);
    cairo_surface_flush(surface);
    cairo_destroy(cr);
    cairo_surface_destroy(surface);
    XSync(dpy, False);
    usleep(300000);
    XDestroyWindow(dpy, win);
    XCloseDisplay(dpy);
    return 0;
}
