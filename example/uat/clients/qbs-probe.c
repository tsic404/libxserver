/* TC-264 wire-evidence probe: a real libX11 client issues a root
 * QueryBestSize(15) request and prints the reply.  Run against the wire
 * recorder's DISPLAY so the request/reply appear in the UAT wire log. */
#include <stdio.h>
#include <X11/Xlib.h>

int main(void)
{
    Display *d = XOpenDisplay(NULL);
    if (!d) {
        fprintf(stderr, "qbs-probe: XOpenDisplay failed\n");
        return 1;
    }
    Window root = DefaultRootWindow(d);
    /* libX11 answers XQueryBestSize(CursorShape, root) client-side from the
     * setup reply, so query a real (non-root) window to force the request onto
     * the wire and get an actual server round-trip. */
    Window win = XCreateSimpleWindow(d, root, 0, 0, 320, 240, 0, 0, 0);
    unsigned int w = 0, h = 0;
    Status s = XQueryBestSize(d, CursorShape, win, 1024, 768, &w, &h);
    XDestroyWindow(d, win);
    printf("qbs-probe: status=%d best_width=%u best_height=%u\n", s, w, h);
    XCloseDisplay(d);
    return (s == 1 && w == 1024 && h == 768) ? 0 : 2;
}
