/*
 * Present + XFIXES/DAMAGE probe for the Present UAT.
 *
 * A real Xlib client: maps a window, accumulates pixmap DAMAGE, turns it into
 * an update region with Subtract, presents it, reuses the pixmap after Idle,
 * and issues NotifyMSC while the compositor still holds the presented frame.
 * Present events are read from the UAT wire trace, not decoded here.
 */
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/Xdamage.h>
#include <X11/extensions/Xfixes.h>
#include <X11/extensions/Xpresent.h>

#include <getopt.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#define WINDOW_WIDTH 200
#define WINDOW_HEIGHT 120
#define COLOR_A 0x003366ccu
#define COLOR_B 0x00ff8800u
#define COLOR_C 0x0033cc66u

static FILE *log_file;

static void log_json(const char *format, ...) {
    va_list args;
    va_start(args, format);
    fputs("{", log_file);
    vfprintf(log_file, format, args);
    fputs("}\n", log_file);
    fflush(log_file);
    va_end(args);
}

static long monotonic_ms(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return now.tv_sec * 1000L + now.tv_nsec / 1000000L;
}

static unsigned long pixel_at(Display *display, Window window, int x, int y) {
    XImage *image = XGetImage(display, window, x, y, 1, 1, AllPlanes, ZPixmap);
    if (image == NULL) {
        return 0;
    }
    unsigned long pixel = XGetPixel(image, 0, 0);
    XDestroyImage(image);
    return pixel;
}

int main(int argc, char **argv) {
    static const struct option options[] = {
        {"log", required_argument, NULL, 'l'},
        {"hold-ms", required_argument, NULL, 'H'},
        {NULL, 0, NULL, 0},
    };
    const char *log_path = NULL;
    int hold_ms = 1500;
    int option = 0;
    while ((option = getopt_long(argc, argv, "", options, NULL)) != -1) {
        if (option == 'l') {
            log_path = optarg;
        } else if (option == 'H') {
            hold_ms = atoi(optarg);
        } else {
            return 2;
        }
    }
    if (log_path == NULL) {
        fprintf(stderr, "usage: %s --log PATH\n", argv[0]);
        return 2;
    }
    log_file = fopen(log_path, "w");
    if (log_file == NULL) {
        perror(log_path);
        return 1;
    }
    Display *display = XOpenDisplay(NULL);
    if (display == NULL) {
        log_json("\"event\":\"open_failed\"");
        return 1;
    }
    int event_base = 0;
    int error_base = 0;
    int present_opcode = 0;
    int xfixes = XFixesQueryExtension(display, &event_base, &error_base);
    int damage = XDamageQueryExtension(display, &event_base, &error_base);
    int present =
        XPresentQueryExtension(display, &present_opcode, &event_base, &error_base);
    int generic_opcode = 0;
    int generic_event = 0;
    int generic_error = 0;
    int generic = XQueryExtension(display, "Generic Event Extension", &generic_opcode,
                                  &generic_event, &generic_error);
    int xfixes_major = 0;
    int xfixes_minor = 0;
    int damage_major = 0;
    int damage_minor = 0;
    int present_major = 0;
    int present_minor = 0;
    if (xfixes) {
        XFixesQueryVersion(display, &xfixes_major, &xfixes_minor);
    }
    if (damage) {
        XDamageQueryVersion(display, &damage_major, &damage_minor);
    }
    if (present) {
        XPresentQueryVersion(display, &present_major, &present_minor);
    }
    log_json("\"event\":\"extensions\",\"xfixes\":%d,\"damage\":%d,\"present\":%d,"
             "\"generic\":%d,\"xfixes_version\":\"%d.%d\","
             "\"damage_version\":\"%d.%d\",\"present_version\":\"%d.%d\"",
             xfixes, damage, present, generic, xfixes_major, xfixes_minor,
             damage_major, damage_minor, present_major, present_minor);
    if (!xfixes || !damage || !present || !generic) {
        log_json("\"event\":\"missing\"");
        return 1;
    }

    int screen = DefaultScreen(display);
    Window window = XCreateSimpleWindow(display, RootWindow(display, screen), 10, 10,
                                        WINDOW_WIDTH, WINDOW_HEIGHT, 0,
                                        BlackPixel(display, screen),
                                        WhitePixel(display, screen));
    XStoreName(display, window, "xsv-present-probe");
    XSelectInput(display, window, ExposureMask | StructureNotifyMask);
    XMapWindow(display, window);
    Pixmap pixmap = XCreatePixmap(display, window, WINDOW_WIDTH, WINDOW_HEIGHT, 24);
    GC gc = XCreateGC(display, pixmap, 0, NULL);
    XSync(display, False);
    log_json("\"event\":\"mapped\",\"window\":%lu,\"pixmap\":%lu",
             (unsigned long)window, (unsigned long)pixmap);

    XID context = XPresentSelectInput(display, window,
                                      PresentIdleNotifyMask | PresentCompleteNotifyMask);
    Damage monitor = XDamageCreate(display, pixmap, XDamageReportDeltaRectangles);
    XserverRegion update = XFixesCreateRegion(display, NULL, 0);

    XSetForeground(display, gc, COLOR_A);
    XFillRectangle(display, pixmap, gc, 0, 0, WINDOW_WIDTH, WINDOW_HEIGHT);
    XSetForeground(display, gc, COLOR_B);
    XFillRectangle(display, pixmap, gc, 20, 20, 60, 40);
    XSync(display, False);
    XDamageSubtract(display, monitor, None, update);
    XSync(display, False);
    int rectangle_count = 0;
    XRectangle *rectangles = XFixesFetchRegion(display, update, &rectangle_count);
    long covered = 0;
    for (int index = 0; index < rectangle_count; index++) {
        covered += (long)rectangles[index].width * rectangles[index].height;
    }
    if (rectangles != NULL) {
        XFree(rectangles);
    }
    log_json("\"event\":\"damage\",\"rectangles\":%d,\"covered\":%ld",
             rectangle_count, covered);
    if (rectangle_count == 0) {
        log_json("\"event\":\"damage_empty\"");
        return 1;
    }

    XPresentPixmap(display, window, pixmap, 1, None, update, 0, 0, None, None, None,
                   PresentOptionCopy, 0, 0, 0, NULL, 0);
    XSync(display, False);
    log_json("\"event\":\"present\",\"serial\":1,\"update\":%lu",
             (unsigned long)update);
    /* The host presents asynchronously; keep the window long enough for the
     * UAT to capture the committed pixmap before the next present. */
    usleep(800000);
    XSync(display, False);
    unsigned long pixel_a = pixel_at(display, window, 5, 5);
    unsigned long pixel_b = pixel_at(display, window, 30, 30);
    log_json("\"event\":\"readback\",\"serial\":1,\"pixels\":[\"%06lx\",\"%06lx\"]",
             pixel_a & 0xffffffu, pixel_b & 0xffffffu);

    XSetForeground(display, gc, COLOR_C);
    XFillRectangle(display, pixmap, gc, 0, 0, WINDOW_WIDTH, WINDOW_HEIGHT);
    XSync(display, False);
    XPresentPixmap(display, window, pixmap, 2, None, None, 0, 0, None, None, None,
                   PresentOptionCopy, 0, 0, 0, NULL, 0);
    XSync(display, False);
    log_json("\"event\":\"present\",\"serial\":2,\"update\":0");
    usleep(250000);
    XSync(display, False);
    unsigned long pixel_c = pixel_at(display, window, 5, 5);
    log_json("\"event\":\"readback\",\"serial\":2,\"pixels\":[\"%06lx\"]",
             pixel_c & 0xffffffu);

    long notify_ms = monotonic_ms();
    XPresentNotifyMSC(display, window, 3, 0, 0, 0);
    XSync(display, False);
    log_json("\"event\":\"notify_msc\",\"serial\":3,\"t_ms\":%ld", notify_ms);
    usleep((useconds_t)hold_ms * 1000);

    XPresentSelectInput(display, window, 0);
    XDamageDestroy(display, monitor);
    XFixesDestroyRegion(display, update);
    XFreeGC(display, gc);
    XFreePixmap(display, pixmap);
    XDestroyWindow(display, window);
    XSync(display, False);
    log_json("\"event\":\"cleanup\",\"context\":%lu", (unsigned long)context);
    XCloseDisplay(display);
    log_json("\"event\":\"exit\"");
    return 0;
}
