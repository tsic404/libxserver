/*
 * logical-display-client: an independent Xlib client for the logical-display UAT.
 *
 * It connects through the authenticated X11 endpoint, opens one mapped
 * managed window, queries RANDR and Xinerama in the same command, moves the
 * window and requests primary/fullscreen changes.  Every configure, RANDR
 * event and input event repaints the window with a new solid colour so the
 * host trace and captured frames can prove fresh content after migration and
 * recovery without reconnecting.
 */
#define _POSIX_C_SOURCE 200809L

#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/Xinerama.h>
#include <X11/extensions/Xrandr.h>

#include <errno.h>
#include <poll.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static FILE *log_file;
static Atom wm_state_atom;
static Atom fullscreen_atom;
static Window root_window;
static Window client_window;
static GC client_gc;
static int window_x = 100;
static int window_y = 100;
static unsigned int window_width = 200;
static unsigned int window_height = 150;
static int rr_event_base = -1;
static unsigned paint_generation = 0;

static int last_x_error;
static unsigned long last_x_error_request;
static unsigned char last_x_error_minor;
static unsigned long last_x_error_resource;

static const uint32_t paint_colors[] = {
    0x2244cc, 0xcc4422, 0x22aa66, 0xaa22aa,
    0xddcc22, 0x22cccc, 0xcc22aa, 0x77dd22,
    0x4466ff, 0xff6644, 0x44ff88, 0xbb44ff,
};

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}

static void log_event(const char *format, ...) {
    if (log_file == NULL) {
        return;
    }
    fprintf(log_file, "{\"t_ms\":%llu,", (unsigned long long)now_ms());
    va_list args;
    va_start(args, format);
    vfprintf(log_file, format, args);
    va_end(args);
    fprintf(log_file, "}\n");
    fflush(log_file);
}

static int trap_x_errors(Display *display, XErrorEvent *event) {
    (void)display;
    last_x_error = event->error_code;
    last_x_error_request = event->request_code;
    last_x_error_minor = event->minor_code;
    last_x_error_resource = event->resourceid;
    return 0;
}

static void clear_x_error(void) {
    last_x_error = 0;
    last_x_error_request = 0;
    last_x_error_minor = 0;
    last_x_error_resource = 0;
}

static void paint_window(Display *display, const char *reason) {
    uint32_t rgb =
        paint_colors[paint_generation % (sizeof(paint_colors) / sizeof(paint_colors[0]))];
    XColor color;
    memset(&color, 0, sizeof(color));
    color.red = (unsigned short)(((rgb >> 16) & 0xffu) * 257u);
    color.green = (unsigned short)(((rgb >> 8) & 0xffu) * 257u);
    color.blue = (unsigned short)((rgb & 0xffu) * 257u);
    color.flags = DoRed | DoGreen | DoBlue;
    unsigned long pixel = rgb;
    if (XAllocColor(display, DefaultColormap(display, DefaultScreen(display)),
                    &color)) {
        pixel = color.pixel;
    }
    XSetForeground(display, client_gc, pixel);
    XFillRectangle(display, client_window, client_gc, 0, 0, window_width,
                   window_height);
    paint_generation++;
    XFlush(display);
    log_event("\"event\":\"painted\",\"gen\":%u,\"color\":\"%06x\","
              "\"reason\":\"%s\",\"width\":%u,\"height\":%u",
              paint_generation, rgb, reason, window_width, window_height);
}

static bool window_snapshot(Display *display, int *map_state, int *x, int *y,
                            unsigned int *width, unsigned int *height) {
    XWindowAttributes attributes;
    if (!XGetWindowAttributes(display, client_window, &attributes)) {
        return false;
    }
    *map_state = attributes.map_state;
    *width = (unsigned int)attributes.width;
    *height = (unsigned int)attributes.height;
    Window child = 0;
    int root_x = attributes.x;
    int root_y = attributes.y;
    if (!XTranslateCoordinates(display, client_window,
                               DefaultRootWindow(display), 0, 0, &root_x,
                               &root_y, &child)) {
        root_x = attributes.x;
        root_y = attributes.y;
    }
    *x = root_x;
    *y = root_y;
    return true;
}

static const char *primary_name(Display *display, XRRScreenResources *resources,
                                RROutput primary) {
    if (primary == None || resources == NULL) {
        return "";
    }
    for (int index = 0; index < resources->noutput; index++) {
        if (resources->outputs[index] != primary) {
            continue;
        }
        XRROutputInfo *info =
            XRRGetOutputInfo(display, resources, resources->outputs[index]);
        if (info == NULL) {
            return "";
        }
        static char name[64];
        snprintf(name, sizeof(name), "%.*s", (int)info->nameLen, info->name);
        XRRFreeOutputInfo(info);
        return name;
    }
    return "";
}

static void log_query(Display *display, unsigned sequence) {
    Window root = DefaultRootWindow(display);
    Window root_return = 0;
    int root_x = 0;
    int root_y = 0;
    unsigned int root_width = 0;
    unsigned int root_height = 0;
    unsigned int root_border = 0;
    unsigned int root_depth = 0;
    (void)XGetGeometry(display, root, &root_return, &root_x, &root_y,
                       &root_width, &root_height, &root_border, &root_depth);
    XRRScreenResources *resources = XRRGetScreenResourcesCurrent(display, root);
    int output_count = resources != NULL ? resources->noutput : 0;
    RROutput primary =
        resources != NULL ? XRRGetOutputPrimary(display, root) : None;
    int map_state = -1;
    int win_x = 0;
    int win_y = 0;
    unsigned int win_width = 0;
    unsigned int win_height = 0;
    bool have_window =
        window_snapshot(display, &map_state, &win_x, &win_y, &win_width,
                        &win_height);
    Bool xinerama_active = XineramaIsActive(display);
    int xinerama_count = 0;
    XineramaScreenInfo *xinerama =
        XineramaQueryScreens(display, &xinerama_count);
    if (!xinerama_active) {
        xinerama_count = 0;
    }

    fprintf(log_file,
            "{\"t_ms\":%llu,\"event\":\"query\",\"seq\":%u,"
            "\"root_width\":%u,\"root_height\":%u,"
            "\"randr_output_count\":%d,\"primary\":\"%s\","
            "\"xinerama_active\":%d,\"xinerama_count\":%d,"
            "\"outputs\":[",
            (unsigned long long)now_ms(), sequence, root_width, root_height,
            output_count, primary_name(display, resources, primary),
            xinerama_active ? 1 : 0, xinerama_count);
    for (int index = 0; index < output_count; index++) {
        XRROutputInfo *info =
            XRRGetOutputInfo(display, resources, resources->outputs[index]);
        if (info == NULL) {
            continue;
        }
        char name[64];
        snprintf(name, sizeof(name), "%.*s", (int)info->nameLen, info->name);
        int crtc_x = 0;
        int crtc_y = 0;
        unsigned int crtc_width = 0;
        unsigned int crtc_height = 0;
        bool active = false;
        if (info->crtc != None) {
            XRRCrtcInfo *crtc =
                XRRGetCrtcInfo(display, resources, info->crtc);
            if (crtc != NULL) {
                active = crtc->mode != None;
                crtc_x = crtc->x;
                crtc_y = crtc->y;
                crtc_width = crtc->width;
                crtc_height = crtc->height;
                XRRFreeCrtcInfo(crtc);
            }
        }
        fprintf(log_file,
                "%s{\"name\":\"%s\",\"xid\":%lu,\"primary\":%s,"
                "\"connected\":%s,\"active\":%s,"
                "\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u,"
                "\"width_mm\":%lu,\"height_mm\":%lu}",
                index == 0 ? "" : ",", name,
                (unsigned long)resources->outputs[index],
                resources->outputs[index] == primary ? "true" : "false",
                info->connection == RR_Connected ? "true" : "false",
                active ? "true" : "false", crtc_x, crtc_y, crtc_width,
                crtc_height, (unsigned long)info->mm_width,
                (unsigned long)info->mm_height);
        XRRFreeOutputInfo(info);
    }
    fprintf(log_file, "],\"xinerama\":[");
    for (int index = 0; index < xinerama_count; index++) {
        fprintf(log_file, "%s{\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d}",
                index == 0 ? "" : ",", xinerama[index].x_org,
                xinerama[index].y_org, xinerama[index].width,
                xinerama[index].height);
    }
    fprintf(log_file,
            "],\"window\":{\"xid\":%lu,\"present\":%s,\"map_state\":%d,"
            "\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u}}\n",
            (unsigned long)client_window, have_window ? "true" : "false",
            map_state, win_x, win_y, win_width, win_height);
    fflush(log_file);
    if (xinerama != NULL) {
        XFree(xinerama);
    }
    if (resources != NULL) {
        XRRFreeScreenResources(resources);
    }
}

static void log_window_state(Display *display, unsigned sequence) {
    int map_state = -1;
    int win_x = 0;
    int win_y = 0;
    unsigned int win_width = 0;
    unsigned int win_height = 0;
    bool present = window_snapshot(display, &map_state, &win_x, &win_y,
                                   &win_width, &win_height);
    log_event("\"event\":\"window_state\",\"seq\":%u,\"xid\":%lu,"
              "\"present\":%s,\"map_state\":%d,\"x\":%d,\"y\":%d,"
              "\"width\":%u,\"height\":%u",
              sequence, (unsigned long)client_window,
              present ? "true" : "false", map_state, win_x, win_y, win_width,
              win_height);
}

static bool send_fullscreen_request(Display *display, long action) {
    XEvent event;
    memset(&event, 0, sizeof(event));
    event.type = ClientMessage;
    event.xclient.window = client_window;
    event.xclient.message_type = wm_state_atom;
    event.xclient.format = 32;
    event.xclient.data.l[0] = action;
    event.xclient.data.l[1] = (long)fullscreen_atom;
    event.xclient.data.l[2] = 0;
    event.xclient.data.l[3] = 1;
    event.xclient.data.l[4] = 0;
    Status sent = XSendEvent(display, root_window, False,
                             SubstructureRedirectMask | SubstructureNotifyMask,
                             &event);
    XFlush(display);
    log_event("\"event\":\"fullscreen_request\",\"action\":%ld,\"sent\":%s",
              action, sent ? "true" : "false");
    return sent != 0;
}

static void request_primary(Display *display, char which) {
    const char *wanted = which == 'b' ? "X11-41" : "X11-40";
    XRRScreenResources *resources =
        XRRGetScreenResourcesCurrent(display, DefaultRootWindow(display));
    RROutput target = None;
    char target_name[64] = "";
    RROutput current_primary =
        resources != NULL
            ? XRRGetOutputPrimary(display, DefaultRootWindow(display))
            : None;
    if (resources != NULL) {
        for (int index = 0; index < resources->noutput; index++) {
            XRROutputInfo *info =
                XRRGetOutputInfo(display, resources, resources->outputs[index]);
            if (info == NULL) {
                continue;
            }
            char name[64];
            snprintf(name, sizeof(name), "%.*s", (int)info->nameLen,
                     info->name);
            bool matches = strcmp(name, wanted) == 0;
            if (!matches && which == 'b') {
                matches = resources->outputs[index] != current_primary;
            } else if (!matches && which == 'a') {
                matches = resources->outputs[index] == current_primary;
            }
            if (matches && target == None) {
                target = resources->outputs[index];
                snprintf(target_name, sizeof(target_name), "%s", name);
            }
            XRRFreeOutputInfo(info);
        }
    }
    clear_x_error();
    if (target != None) {
        XRRSetOutputPrimary(display, DefaultRootWindow(display), target);
        XSync(display, False);
    }
    log_event("\"event\":\"primary_request\",\"which\":\"%c\","
              "\"target\":\"%s\",\"output_xid\":%lu,\"error\":%d,"
              "\"request_code\":%lu,\"minor\":%u",
              which, target_name, (unsigned long)target, last_x_error,
              last_x_error_request, (unsigned)last_x_error_minor);
    clear_x_error();
    if (resources != NULL) {
        XRRFreeScreenResources(resources);
    }
}

static void handle_events(Display *display, bool *dirty, const char **reason) {
    while (XPending(display) > 0) {
        XEvent event;
        XNextEvent(display, &event);
        if (event.type == ConfigureNotify) {
            if (event.xconfigure.window != client_window) {
                continue;
            }
            window_x = event.xconfigure.x;
            window_y = event.xconfigure.y;
            window_width = (unsigned int)event.xconfigure.width;
            window_height = (unsigned int)event.xconfigure.height;
            log_event("\"event\":\"configure_notify\",\"x\":%d,\"y\":%d,"
                      "\"width\":%u,\"height\":%u",
                      window_x, window_y, window_width, window_height);
            *dirty = true;
            *reason = "configure";
        } else if (event.type == Expose) {
            if (event.xexpose.window != client_window) {
                continue;
            }
            log_event("\"event\":\"expose\",\"x\":%d,\"y\":%d,"
                      "\"width\":%u,\"height\":%u",
                      event.xexpose.x, event.xexpose.y,
                      (unsigned)event.xexpose.width,
                      (unsigned)event.xexpose.height);
            *dirty = true;
            *reason = "expose";
        } else if (event.type == MapNotify) {
            if (event.xmap.window == client_window) {
                log_event("\"event\":\"mapped\",\"xid\":%lu",
                          (unsigned long)client_window);
                *dirty = true;
                *reason = "map";
            }
        } else if (event.type == ButtonPress) {
            log_event("\"event\":\"input\",\"kind\":\"button\","
                      "\"button\":%u,\"x\":%d,\"y\":%d,\"time\":%lu",
                      event.xbutton.button, event.xbutton.x, event.xbutton.y,
                      (unsigned long)event.xbutton.time);
            *dirty = true;
            *reason = "input";
        } else if (event.type == KeyPress) {
            log_event("\"event\":\"input\",\"kind\":\"key\","
                      "\"keycode\":%u,\"time\":%lu",
                      event.xkey.keycode, (unsigned long)event.xkey.time);
            *dirty = true;
            *reason = "input";
        } else if (event.type == MotionNotify) {
            log_event("\"event\":\"pointer_motion\",\"x\":%d,\"y\":%d",
                      event.xmotion.x, event.xmotion.y);
        } else if (rr_event_base >= 0 &&
                   event.type == rr_event_base + RRScreenChangeNotify) {
            XRRUpdateConfiguration(&event);
            log_event("\"event\":\"randr_screen_change\"");
            *dirty = true;
            *reason = "randr";
        } else if (rr_event_base >= 0 && event.type == rr_event_base + RRNotify) {
            XRRNotifyEvent *notify = (XRRNotifyEvent *)&event;
            const char *subtype =
                notify->subtype == RRNotify_CrtcChange      ? "crtc"
                : notify->subtype == RRNotify_OutputChange ? "output"
                : notify->subtype == RRNotify_OutputProperty
                    ? "output_property"
                    : "other";
            log_event("\"event\":\"randr_notify\",\"subtype\":\"%s\"",
                      subtype);
            *dirty = true;
            *reason = "randr";
        } else {
            log_event("\"event\":\"x_event\",\"type\":%d", event.type);
        }
    }
}

static bool process_command(Display *display, char *line, unsigned *query_seq,
                            bool *quit) {
    while (*line == ' ' || *line == '\t' || *line == '\r') {
        line++;
    }
    size_t length = strlen(line);
    while (length > 0 &&
           (line[length - 1] == ' ' || line[length - 1] == '\t' ||
            line[length - 1] == '\r')) {
        line[--length] = '\0';
    }
    if (length == 0) {
        return true;
    }
    char *command = strtok(line, " \t");
    if (command == NULL) {
        return true;
    }
    if (strcmp(command, "query") == 0) {
        (*query_seq)++;
        log_query(display, *query_seq);
    } else if (strcmp(command, "window-query") == 0) {
        (*query_seq)++;
        log_window_state(display, *query_seq);
    } else if (strcmp(command, "move") == 0) {
        char *xs = strtok(NULL, " \t");
        char *ys = strtok(NULL, " \t");
        if (xs == NULL || ys == NULL) {
            log_event("\"event\":\"command_error\",\"command\":\"move\"");
            return false;
        }
        int x = atoi(xs);
        int y = atoi(ys);
        XMoveWindow(display, client_window, x, y);
        XFlush(display);
        log_event("\"event\":\"move_request\",\"x\":%d,\"y\":%d", x, y);
    } else if (strcmp(command, "fullscreen") == 0) {
        (void)send_fullscreen_request(display, 1);
    } else if (strcmp(command, "unfullscreen") == 0) {
        (void)send_fullscreen_request(display, 0);
    } else if (strcmp(command, "request-primary") == 0) {
        char *which = strtok(NULL, " \t");
        request_primary(display, which != NULL && which[0] == 'a' ? 'a' : 'b');
    } else if (strcmp(command, "redraw") == 0) {
        paint_window(display, "command");
    } else if (strcmp(command, "quit") == 0) {
        *quit = true;
    } else {
        log_event("\"event\":\"command_error\",\"command\":\"%s\"", command);
        return false;
    }
    return true;
}

int main(int argc, char *argv[]) {
    const char *log_path = NULL;
    for (int index = 1; index < argc; index++) {
        if (strcmp(argv[index], "--log") == 0 && index + 1 < argc) {
            log_path = argv[++index];
        } else if (strcmp(argv[index], "--x") == 0 && index + 1 < argc) {
            window_x = atoi(argv[++index]);
        } else if (strcmp(argv[index], "--y") == 0 && index + 1 < argc) {
            window_y = atoi(argv[++index]);
        } else if (strcmp(argv[index], "--width") == 0 && index + 1 < argc) {
            window_width = (unsigned int)atoi(argv[++index]);
        } else if (strcmp(argv[index], "--height") == 0 && index + 1 < argc) {
            window_height = (unsigned int)atoi(argv[++index]);
        } else {
            fprintf(stderr, "usage: %s --log PATH [--x N --y N --width N --height N]\n",
                    argv[0]);
            return 2;
        }
    }
    if (log_path == NULL) {
        fprintf(stderr, "--log PATH is required\n");
        return 2;
    }
    log_file = fopen(log_path, "w");
    if (log_file == NULL) {
        perror(log_path);
        return 1;
    }
    Display *display = XOpenDisplay(NULL);
    if (display == NULL) {
        fprintf(stderr, "cannot open the authenticated X11 display\n");
        fclose(log_file);
        return 1;
    }
    XSetErrorHandler(trap_x_errors);
    int rr_error_base = -1;
    int randr_major = 0;
    int randr_minor = 0;
    bool have_randr = XRRQueryExtension(display, &rr_event_base, &rr_error_base) != 0;
    if (have_randr) {
        (void)XRRQueryVersion(display, &randr_major, &randr_minor);
    }
    root_window = DefaultRootWindow(display);
    if (have_randr) {
        XRRSelectInput(display, root_window,
                       RRScreenChangeNotifyMask | RRCrtcChangeNotifyMask |
                           RROutputChangeNotifyMask |
                           RROutputPropertyNotifyMask);
    }
    wm_state_atom = XInternAtom(display, "_NET_WM_STATE", False);
    fullscreen_atom =
        XInternAtom(display, "_NET_WM_STATE_FULLSCREEN", False);
    client_window =
        XCreateSimpleWindow(display, root_window, window_x, window_y,
                            window_width, window_height, 0,
                            BlackPixel(display, DefaultScreen(display)),
                            BlackPixel(display, DefaultScreen(display)));
    XSelectInput(display, client_window,
                 ExposureMask | StructureNotifyMask | ButtonPressMask |
                     KeyPressMask | PointerMotionMask);
    client_gc = XCreateGC(display, client_window, 0, NULL);
    XMapWindow(display, client_window);
    XSync(display, False);
    log_event("\"event\":\"connected\",\"xid\":%lu,\"root\":%lu,"
              "\"randr\":%s,\"randr_major\":%d,\"randr_minor\":%d,"
              "\"randr_event_base\":%d,\"randr_error_base\":%d,"
              "\"width\":%u,\"height\":%u",
              (unsigned long)client_window, (unsigned long)root_window,
              have_randr ? "true" : "false", randr_major, randr_minor,
              rr_event_base, rr_error_base, window_width, window_height);

    unsigned query_seq = 0;
    bool dirty = false;
    const char *dirty_reason = "initial";
    char line[256];
    size_t line_len = 0;
    bool quit = false;
    while (!quit) {
        handle_events(display, &dirty, &dirty_reason);
        if (dirty) {
            paint_window(display, dirty_reason);
            dirty = false;
            dirty_reason = "";
        }
        struct pollfd fds[2] = {
            {.fd = ConnectionNumber(display), .events = POLLIN},
            {.fd = STDIN_FILENO, .events = POLLIN},
        };
        int ready = poll(fds, 2, 50);
        if (ready < 0) {
            if (errno == EINTR) {
                continue;
            }
            break;
        }
        if ((fds[0].revents & POLLIN) != 0) {
            handle_events(display, &dirty, &dirty_reason);
        }
        if ((fds[1].revents & POLLIN) != 0) {
            char chunk[128];
            ssize_t got = read(STDIN_FILENO, chunk, sizeof(chunk));
            if (got > 0) {
                for (ssize_t index = 0; index < got; index++) {
                    if (chunk[index] == '\n') {
                        line[line_len] = '\0';
                        if (!process_command(display, line, &query_seq,
                                             &quit)) {
                            log_event("\"event\":\"command_error\","
                                      "\"line\":\"%s\"",
                                      line);
                        }
                        line_len = 0;
                    } else if (line_len + 1 < sizeof(line)) {
                        line[line_len++] = chunk[index];
                    }
                }
            }
        }
        if ((fds[1].revents & (POLLHUP | POLLERR)) != 0 &&
            (fds[1].revents & POLLIN) == 0) {
            break;
        }
        if (dirty) {
            paint_window(display, dirty_reason);
            dirty = false;
            dirty_reason = "";
        }
    }
    XDestroyWindow(display, client_window);
    XCloseDisplay(display);
    log_event("\"event\":\"closed\"");
    fclose(log_file);
    return 0;
}
