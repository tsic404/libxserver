/* TC-148: a native libX11 client opens and closes a display against an xkb-only
 * libxserver host.  libX11 performs the XKB discovery and UseExtension(1,0)
 * handshake itself during XOpenDisplay; this probe just opens and closes, so
 * the wire recorder between the client and the server captures the real
 * handshake and clean teardown. */
#include <stdio.h>
#include <X11/XKBlib.h>
#include <X11/Xlib.h>

int main(void)
{
    Display *d = XOpenDisplay(NULL);
    if (!d) {
        fprintf(stderr, "xkb-discovery-client: XOpenDisplay failed\n");
        return 1;
    }
    int xkb_major = 0, xkb_event = 0, xkb_error = 0;
    /* XkbQueryExtension forces libX11 to run its XKB negotiation if it has not
     * already, and reports the negotiated opcode/event/error. */
    Bool have_xkb = XkbQueryExtension(d, &xkb_major, &xkb_event, &xkb_error,
                                      NULL, NULL);
    printf("xkb-discovery-client: vendor=%s release=%u\n",
           ServerVendor(d), VendorRelease(d));
    printf("xkb-discovery-client: xkb_negotiated=%s opcode=%d event_base=%d error_base=%d\n",
           have_xkb ? "true" : "false", xkb_major, xkb_event, xkb_error);
    XCloseDisplay(d);
    printf("xkb-discovery-client: closed cleanly\n");
    return have_xkb ? 0 : 2;
}
