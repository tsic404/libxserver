/*
 * cairo X11 probe for the packed-upload UAT.
 *
 * A real Xlib client that paints through cairo's X11 surface: a solid
 * background, a filled disc, and optionally a small solid square.  cairo picks
 * RENDER, MIT-SHM, or the core PutImage fallback from what the server
 * advertises, so the same binary exercises every upload path.  Adjustable
 * geometry lets the core-only run stay under the request cap.
 */
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <cairo.h>
#include <cairo-xlib.h>
#include <getopt.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static FILE *log_file;
static volatile sig_atomic_t interrupted;

static void log_json(const char *format, ...) {
    va_list args;
    va_start(args, format);
    fputs("{", log_file);
    vfprintf(log_file, format, args);
    fputs("}\n", log_file);
    fflush(log_file);
    va_end(args);
}

static void terminate_cb(int signal_number) {
    (void)signal_number;
    interrupted = 1;
}

int main(int argc, char **argv) {
    static const struct option options[] = {
        {"log", required_argument, NULL, 'l'},
        {"width", required_argument, NULL, 'w'},
        {"height", required_argument, NULL, 'h'},
        {"radius", required_argument, NULL, 'r'},
        {"x", required_argument, NULL, 'x'},
        {"y", required_argument, NULL, 'y'},
        {"hold-ms", required_argument, NULL, 'H'},
        {NULL, 0, NULL, 0},
    };
    const char *log_path = NULL;
    int width = 320;
    int height = 240;
    int radius = 70;
    int x = 0;
    int y = 0;
    int hold_ms = 4000;
    int option = 0;
    while ((option = getopt_long(argc, argv, "", options, NULL)) != -1) {
        switch (option) {
        case 'l': log_path = optarg; break;
        case 'w': width = atoi(optarg); break;
        case 'h': height = atoi(optarg); break;
        case 'r': radius = atoi(optarg); break;
        case 'x': x = atoi(optarg); break;
        case 'y': y = atoi(optarg); break;
        case 'H': hold_ms = atoi(optarg); break;
        default: return 2;
        }
    }
    if (log_path == NULL) {
        fprintf(stderr, "usage: %s --log PATH [--width N --height N]\n", argv[0]);
        return 2;
    }
    log_file = fopen(log_path, "w");
    if (log_file == NULL) {
        perror(log_path);
        return 1;
    }
    signal(SIGTERM, terminate_cb);
    signal(SIGINT, terminate_cb);

    Display *dpy = XOpenDisplay(NULL);
    if (dpy == NULL) {
        log_json("\"event\":\"open_failed\"");
        return 1;
    }
    int screen = DefaultScreen(dpy);
    log_json("\"event\":\"open\",\"vendor\":\"%s\"", ServerVendor(dpy));
    Window window = XCreateSimpleWindow(dpy, RootWindow(dpy, screen), x, y,
                                        (unsigned)width, (unsigned)height, 0,
                                        BlackPixel(dpy, screen),
                                        WhitePixel(dpy, screen));
    XStoreName(dpy, window, "xsv-cairo-probe");
    XSelectInput(dpy, window, ExposureMask | StructureNotifyMask);
    XMapWindow(dpy, window);
    XSync(dpy, False);
    log_json("\"event\":\"mapped\",\"width\":%d,\"height\":%d,\"x\":%d,\"y\":%d",
             width, height, x, y);
    usleep(200000);

    cairo_surface_t *surface = cairo_xlib_surface_create(
        dpy, window, DefaultVisual(dpy, screen), width, height);
    cairo_t *cr = cairo_create(surface);
    cairo_set_source_rgb(cr, 0.2, 0.7, 0.3);
    cairo_paint(cr);
    cairo_set_source_rgb(cr, 0.8, 0.1, 0.4);
    cairo_arc(cr, width / 2.0, height / 2.0, radius, 0, 2 * 3.14159265358979);
    cairo_fill(cr);
    cairo_surface_flush(surface);
    cairo_destroy(cr);
    cairo_surface_destroy(surface);
    XSync(dpy, False);
    log_json("\"event\":\"drew\"");

    long waited = 0;
    while (!interrupted && waited < hold_ms) {
        struct timespec pause = {.tv_sec = 0, .tv_nsec = 20 * 1000 * 1000};
        while (nanosleep(&pause, &pause) < 0 && !interrupted) {
        }
        waited += 20;
        XFlush(dpy);
    }
    log_json("\"event\":\"closing\"");
    XDestroyWindow(dpy, window);
    XSync(dpy, False);
    XCloseDisplay(dpy);
    log_json("\"event\":\"exit\"");
    return 0;
}
