/*
 * x11-app: a real X11 client for the real-compositor UAT.
 *
 * It speaks the declared libxserver subset directly over the compositor's
 * adopted Unix socket: authenticated setup, window creation, attribute and
 * event-mask changes, software fills, focus and an active pointer grab.  No
 * libX11 or libxcb is involved.  Received events are written as JSON lines so
 * the UAT can verify popup/grab routing, focus changes and that compositor
 * shortcuts never arrive here.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <getopt.h>
#include <poll.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

/* Request opcodes (declared subset). */
#define OP_CREATE_WINDOW 1
#define OP_CHANGE_WINDOW_ATTRIBUTES 2
#define OP_DESTROY_WINDOW 4
#define OP_MAP_WINDOW 8
#define OP_UNMAP_WINDOW 10
#define OP_GRAB_POINTER 26
#define OP_UNGRAB_POINTER 27
#define OP_SET_INPUT_FOCUS 42

#define CW_BACK_PIXEL (1u << 1)
#define CW_BORDER_PIXEL (1u << 3)
#define CW_OVERRIDE_REDIRECT (1u << 9)
#define CW_EVENT_MASK (1u << 11)

#define GC_FUNCTION (1u << 0)
#define GC_PLANE_MASK (1u << 1)
#define GC_FOREGROUND (1u << 2)

#define OP_CREATE_PIXMAP 53
#define OP_POLY_FILL_ARC 71
#define OP_QUERY_EXTENSION 98

#define SHAPE_OP_SET 0
#define SHAPE_KIND_BOUNDING 0

/* RENDER 0.11 minors in the declared subset. */
#define RENDER_QUERY_VERSION 0
#define RENDER_QUERY_PICT_FORMATS 1
#define RENDER_CREATE_PICTURE 4
#define RENDER_TRAPEZOIDS 10
#define RENDER_FILL_RECTANGLES 26
#define RENDER_CREATE_SOLID_FILL 33
#define RENDER_OP_SRC 1
#define RENDER_OP_OVER 3

#define EVENT_KEY_PRESS 2
#define EVENT_KEY_RELEASE 3
#define EVENT_BUTTON_PRESS 4
#define EVENT_BUTTON_RELEASE 5
#define EVENT_MOTION 6
#define EVENT_ENTER 7
#define EVENT_LEAVE 8
#define EVENT_FOCUS_IN 9
#define EVENT_FOCUS_OUT 10
#define EVENT_MAP_NOTIFY 19
#define EVENT_UNMAP_NOTIFY 18
#define EVENT_DESTROY_NOTIFY 17
#define EVENT_CONFIGURE_NOTIFY 22
#define EVENT_CLIENT_MESSAGE 33

#define OP_PUT_IMAGE 72
#define OP_CREATE_COLORMAP 78
/* CreateWindow value bits used by the ARGB transparency window. */
#define CW_COLORMAP (1u << 13)
/* The default maximum request length is 4096 four-byte units. */
#define PUT_IMAGE_MAX_UNITS 4096u

#define OP_INTERN_ATOM 16
#define OP_CHANGE_PROPERTY 18
#define ATOM_ATOM 4u

#define INPUT_MASK_KEY_PRESS (1u << 0)
#define INPUT_MASK_KEY_RELEASE (1u << 1)
#define INPUT_MASK_BUTTON_PRESS (1u << 2)
#define INPUT_MASK_BUTTON_RELEASE (1u << 3)
#define INPUT_MASK_ENTER (1u << 4)
#define INPUT_MASK_LEAVE (1u << 5)
#define INPUT_MASK_MOTION (1u << 6)
#define INPUT_MASK_STRUCTURE (1u << 17)
#define INPUT_MASK_SUBSTRUCTURE (1u << 19)
#define INPUT_MASK_FOCUS (1u << 21)

#define GRAB_MASK (INPUT_MASK_BUTTON_PRESS | INPUT_MASK_BUTTON_RELEASE | \
                   INPUT_MASK_ENTER | INPUT_MASK_LEAVE | INPUT_MASK_MOTION)
#define WATCH_MASK (INPUT_MASK_KEY_PRESS | INPUT_MASK_KEY_RELEASE | \
                    INPUT_MASK_BUTTON_PRESS | INPUT_MASK_BUTTON_RELEASE | \
                    INPUT_MASK_ENTER | INPUT_MASK_LEAVE | INPUT_MASK_MOTION | \
                    INPUT_MASK_STRUCTURE | INPUT_MASK_SUBSTRUCTURE | \
                    INPUT_MASK_FOCUS)

struct client {
    int fd;
    FILE *log;
    uint32_t next_id;
    uint32_t id_base;
    uint32_t id_mask;
    uint32_t root;
    uint32_t root_visual;
    uint32_t argb_visual;
    uint32_t main_window;
    uint32_t popup_window;
    uint32_t dialog_window;
    uint32_t main_gc;
    uint32_t popup_gc;
    uint32_t atom_wm_protocols;
    uint32_t atom_wm_delete_window;
    uint32_t atom_wm_transient_for;
    double main_color[3];
    double popup_color[3];
    uint16_t main_width;
    uint16_t main_height;
    bool grabbed;
    bool grab_pending;
    bool focus_set;
    bool popup_mapped;
    /* The client declared WM_DELETE_WINDOW and must exit on its own when the
     * host routes it (C-167): the host never kills the process. */
    bool close_requested;
    int event_lines;
};

/* A terminated UAT client closes its display connection itself, so the server
 * observes the same normal disconnect an application exit produces. */
static volatile sig_atomic_t interrupted;

static void terminate_on_signal(int signal_number) {
    (void)signal_number;
    interrupted = 1;
}

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}

static void log_event(struct client *client, const char *format, ...) {
    if (client->log == NULL || client->event_lines > 4000) {
        return;
    }
    client->event_lines++;
    fprintf(client->log, "{\"t_ms\":%llu,", (unsigned long long)now_ms());
    va_list args;
    va_start(args, format);
    vfprintf(client->log, format, args);
    va_end(args);
    fprintf(client->log, "}\n");
    fflush(client->log);
}

/* --------------------------------------------------------------- encoding */

static void put16(uint8_t *out, uint16_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)(value >> 8);
}

static void put32(uint8_t *out, uint32_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)((value >> 8) & 0xffu);
    out[2] = (uint8_t)((value >> 16) & 0xffu);
    out[3] = (uint8_t)((value >> 24) & 0xffu);
}

static int16_t get16(const uint8_t *in) {
    return (int16_t)((uint16_t)in[0] | ((uint16_t)in[1] << 8));
}

static uint32_t get32(const uint8_t *in) {
    return (uint32_t)in[0] | ((uint32_t)in[1] << 8) | ((uint32_t)in[2] << 16) |
           ((uint32_t)in[3] << 24);
}

static bool write_all(int fd, const void *data, size_t size) {
    const uint8_t *bytes = data;
    while (size > 0) {
        ssize_t written = write(fd, bytes, size);
        if (written < 0) {
            if (errno == EINTR) {
                continue;
            }
            return false;
        }
        bytes += written;
        size -= (size_t)written;
    }
    return true;
}

static bool read_exact(int fd, void *data, size_t size) {
    uint8_t *bytes = data;
    while (size > 0) {
        ssize_t got = read(fd, bytes, size);
        if (got <= 0) {
            if (got < 0 && errno == EINTR) {
                continue;
            }
            return false;
        }
        bytes += got;
        size -= (size_t)got;
    }
    return true;
}

/* ---------------------------------------------------------------- requests */

static uint32_t new_id(struct client *client) {
    return client->id_base + client->next_id++;
}

static void create_window(struct client *client, uint32_t window, uint32_t parent,
                          int16_t x, int16_t y, uint16_t width, uint16_t height,
                          uint16_t border, uint16_t class, uint16_t depth,
                          uint32_t mask, const uint32_t *values, size_t count) {
    uint8_t request[64];
    memset(request, 0, sizeof(request));
    request[0] = OP_CREATE_WINDOW;
    request[1] = (uint8_t)depth;
    put16(request + 2, (uint16_t)(8 + count));
    put32(request + 4, window);
    put32(request + 8, parent);
    put16(request + 12, (uint16_t)x);
    put16(request + 14, (uint16_t)y);
    put16(request + 16, width);
    put16(request + 18, height);
    put16(request + 20, border);
    put16(request + 22, class);
    put32(request + 24, 0); /* CopyFromParent visual */
    put32(request + 28, mask);
    for (size_t i = 0; i < count; i++) {
        put32(request + 32 + i * 4, values[i]);
    }
    write_all(client->fd, request, 32 + count * 4);
}

static void create_gc(struct client *client, uint32_t gc, uint32_t drawable,
                      uint32_t foreground) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = 55; /* CreateGC */
    put16(request + 2, 5);
    put32(request + 4, gc);
    put32(request + 8, drawable);
    put32(request + 12, GC_FOREGROUND);
    put32(request + 16, foreground);
    write_all(client->fd, request, 20);
}

static void poly_fill(struct client *client, uint32_t drawable, uint32_t gc, int16_t x,
                      int16_t y, uint16_t width, uint16_t height) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = 70; /* PolyFillRectangle */
    put16(request + 2, 5);
    put32(request + 4, drawable);
    put32(request + 8, gc);
    put16(request + 12, (uint16_t)x);
    put16(request + 14, (uint16_t)y);
    put16(request + 16, width);
    put16(request + 18, height);
    write_all(client->fd, request, 20);
}

static void map_window(struct client *client, uint32_t window) {
    uint8_t request[8] = {OP_MAP_WINDOW, 0, 2, 0, 0, 0, 0, 0};
    put32(request + 4, window);
    write_all(client->fd, request, sizeof(request));
}

static void set_input_focus(struct client *client, uint32_t window, uint8_t revert) {
    uint8_t request[12] = {OP_SET_INPUT_FOCUS, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0};
    request[1] = revert;
    put32(request + 4, window);
    put32(request + 8, 0); /* CurrentTime */
    write_all(client->fd, request, sizeof(request));
}

static void grab_pointer(struct client *client, uint32_t window) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = OP_GRAB_POINTER;
    request[1] = 0; /* owner_events: no */
    put16(request + 2, 6);
    put32(request + 4, window);
    put16(request + 8, (uint16_t)(GRAB_MASK & 0xffff));
    request[10] = 1; /* pointer_mode: async */
    request[11] = 1; /* keyboard_mode: async */
    write_all(client->fd, request, sizeof(request));
}

static void ungrab_pointer(struct client *client) {
    uint8_t request[8] = {OP_UNGRAB_POINTER, 0, 2, 0, 0, 0, 0, 0};
    write_all(client->fd, request, sizeof(request));
}

static uint32_t pack_color(const double rgb[3]) {
    uint32_t r = (uint32_t)(rgb[0] * 255.0 + 0.5) & 0xffu;
    uint32_t g = (uint32_t)(rgb[1] * 255.0 + 0.5) & 0xffu;
    uint32_t b = (uint32_t)(rgb[2] * 255.0 + 0.5) & 0xffu;
    return (r << 16) | (g << 8) | b;
}

/* ------------------------------------------------------------- shape demo */

static void create_pixmap(struct client *client, uint32_t pixmap, uint32_t drawable,
                          uint16_t width, uint16_t height) {
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = OP_CREATE_PIXMAP;
    request[1] = 1; /* depth */
    put16(request + 2, 4);
    put32(request + 4, pixmap);
    put32(request + 8, drawable);
    put16(request + 12, width);
    put16(request + 14, height);
    write_all(client->fd, request, sizeof(request));
}

static void create_gc_values(struct client *client, uint32_t gc, uint32_t drawable,
                             uint32_t mask, const uint32_t *values, size_t count) {
    uint8_t request[64];
    memset(request, 0, sizeof(request));
    request[0] = 55; /* CreateGC */
    put16(request + 2, (uint16_t)(4 + count));
    put32(request + 4, gc);
    put32(request + 8, drawable);
    put32(request + 12, mask);
    for (size_t i = 0; i < count; i++) {
        put32(request + 16 + i * 4, values[i]);
    }
    write_all(client->fd, request, 16 + count * 4);
}

static void poly_fill_arc(struct client *client, uint32_t drawable, uint32_t gc,
                          int16_t x, int16_t y, uint16_t width, uint16_t height,
                          int16_t angle1, int16_t angle2) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = OP_POLY_FILL_ARC;
    put16(request + 2, 6);
    put32(request + 4, drawable);
    put32(request + 8, gc);
    put16(request + 12, (uint16_t)x);
    put16(request + 14, (uint16_t)y);
    put16(request + 16, width);
    put16(request + 18, height);
    put16(request + 20, (uint16_t)angle1);
    put16(request + 22, (uint16_t)angle2);
    write_all(client->fd, request, 24);
}

static void shape_mask(struct client *client, uint8_t major, uint32_t window,
                       uint32_t pixmap) {
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = 2; /* Mask */
    put16(request + 2, 5);
    request[4] = SHAPE_OP_SET;
    request[5] = SHAPE_KIND_BOUNDING;
    put32(request + 8, window);
    put16(request + 12, 0);
    put16(request + 14, 0);
    put32(request + 16, pixmap);
    write_all(client->fd, request, sizeof(request));
}

/* ------------------------------------------------------------------ setup */

static bool connect_display(struct client *client, const char *socket_path,
                            const uint8_t *cookie, size_t cookie_len) {
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        return false;
    }
    struct sockaddr_un address = {.sun_family = AF_UNIX};
    snprintf(address.sun_path, sizeof(address.sun_path), "%s", socket_path);
    if (connect(fd, (struct sockaddr *)&address, sizeof(address)) < 0) {
        close(fd);
        return false;
    }
    client->fd = fd;
    static const char auth_name[] = "MIT-MAGIC-COOKIE-1";
    uint8_t request[64];
    memset(request, 0, sizeof(request));
    size_t name_padded = (sizeof(auth_name) + 3u) & ~3u;
    size_t data_padded = (cookie_len + 3u) & ~3u;
    size_t total = 12 + name_padded + data_padded;
    request[0] = 'l';
    put16(request + 2, 11);
    put16(request + 4, 0);
    put16(request + 6, (uint16_t)(sizeof(auth_name) - 1));
    put16(request + 8, (uint16_t)cookie_len);
    memcpy(request + 12, auth_name, sizeof(auth_name) - 1);
    memcpy(request + 12 + name_padded, cookie, cookie_len);
    if (!write_all(fd, request, total)) {
        return false;
    }
    uint8_t header[8];
    if (!read_exact(fd, header, sizeof(header))) {
        return false;
    }
    uint16_t length = (uint16_t)((uint16_t)header[6] | ((uint16_t)header[7] << 8));
    size_t rest = (size_t)length * 4u;
    uint8_t *message = calloc(1, 8 + rest);
    if (message == NULL) {
        return false;
    }
    memcpy(message, header, 8);
    if (rest > 0 && !read_exact(fd, message + 8, rest)) {
        free(message);
        return false;
    }
    if (message[0] != 1) {
        fprintf(stderr, "x11-app: setup failed\n");
        free(message);
        return false;
    }
    client->id_base = get32(message + 12);
    client->id_mask = get32(message + 16);
    uint16_t vendor_len = (uint16_t)((uint16_t)message[24] | ((uint16_t)message[25] << 8));
    size_t vendor_padded = ((size_t)vendor_len + 3u) & ~3u;
    size_t formats = message[29];
    size_t screen_start = 40 + vendor_padded + formats * 8u;
    if (8 + rest < screen_start + 40) {
        free(message);
        return false;
    }
    client->root = get32(message + screen_start);
    client->root_visual = get32(message + screen_start + 32);
    /* Walk the screen's allowed depths for the depth-32 TrueColor visual; it
     * only exists under `render_argb`. */
    size_t reply_total = 8 + rest;
    size_t cursor = screen_start + 40;
    if (cursor <= reply_total) {
        uint8_t num_depths = message[screen_start + 39];
        for (uint8_t depth_index = 0; depth_index < num_depths; depth_index++) {
            if (cursor + 8 > reply_total) {
                break;
            }
            uint8_t depth = message[cursor];
            uint16_t visuals =
                (uint16_t)(message[cursor + 2] | (message[cursor + 3] << 8));
            cursor += 8;
            for (uint16_t visual_index = 0; visual_index < visuals; visual_index++) {
                if (cursor + 24 > reply_total) {
                    break;
                }
                uint32_t visual = get32(message + cursor);
                uint8_t class = message[cursor + 4];
                if (depth == 32 && class == 4) {
                    client->argb_visual = visual;
                }
                cursor += 24;
            }
        }
    }
    free(message);
    return true;
}

static void event_from_bytes(struct client *client, const uint8_t *event) {
    uint8_t type = event[0] & 0x7f;
    switch (type) {
    case EVENT_KEY_PRESS:
    case EVENT_KEY_RELEASE:
        log_event(client, "\"event\":\"key\",\"kind\":\"%s\",\"keycode\":%u,"
                          "\"event_window\":%u,\"state\":%u",
                  type == EVENT_KEY_PRESS ? "press" : "release", event[1],
                  get32(event + 12), (uint16_t)(event[28] | (event[29] << 8)));
        break;
    case EVENT_BUTTON_PRESS:
    case EVENT_BUTTON_RELEASE:
        log_event(client, "\"event\":\"button\",\"kind\":\"%s\",\"button\":%u,"
                          "\"event_window\":%u,\"root_x\":%d,\"root_y\":%d,"
                          "\"event_x\":%d,\"event_y\":%d",
                  type == EVENT_BUTTON_PRESS ? "press" : "release", event[1],
                  get32(event + 12), get16(event + 20), get16(event + 22),
                  get16(event + 24), get16(event + 26));
        break;
    case EVENT_MOTION:
        log_event(client, "\"event\":\"motion\",\"event_window\":%u,"
                          "\"root_x\":%d,\"root_y\":%d,\"event_x\":%d,\"event_y\":%d",
                  get32(event + 12), get16(event + 20), get16(event + 22),
                  get16(event + 24), get16(event + 26));
        break;
    case EVENT_ENTER:
    case EVENT_LEAVE:
        log_event(client, "\"event\":\"%s\",\"event_window\":%u,\"mode\":%u",
                  type == EVENT_ENTER ? "enter" : "leave", get32(event + 12),
                  event[30]);
        break;
    case EVENT_FOCUS_IN:
    case EVENT_FOCUS_OUT:
        log_event(client, "\"event\":\"%s\",\"event_window\":%u,\"detail\":%u,"
                          "\"mode\":%u",
                  type == EVENT_FOCUS_IN ? "focus_in" : "focus_out",
                  get32(event + 4), event[1], event[8]);
        break;
    case EVENT_MAP_NOTIFY:
        log_event(client, "\"event\":\"map_notify\",\"window\":%u", get32(event + 4));
        break;
    case EVENT_UNMAP_NOTIFY:
        log_event(client, "\"event\":\"unmap_notify\",\"window\":%u", get32(event + 4));
        break;
    case EVENT_DESTROY_NOTIFY:
        log_event(client, "\"event\":\"destroy_notify\",\"window\":%u",
                  get32(event + 4));
        break;
    case EVENT_CONFIGURE_NOTIFY: {
        uint32_t window = get32(event + 4);
        /* ConfigureNotify carries `above` (the sibling) before the window
         * geometry, so x/y/width/height start at byte 16. */
        uint16_t width = (uint16_t)get16(event + 20);
        uint16_t height = (uint16_t)get16(event + 22);
        log_event(client, "\"event\":\"configure_notify\",\"window\":%u,"
                          "\"above\":%u,\"x\":%d,\"y\":%d,\"width\":%u,"
                          "\"height\":%u",
                  window, get32(event + 12), get16(event + 16),
                  get16(event + 18), width, height);
        if (window == client->main_window && width > 24 && height > 24) {
            /* Repaint the interior at the geometry the host configured, which
             * is what the visible frame must show after a host resize. */
            client->main_width = width;
            client->main_height = height;
            poly_fill(client, client->main_window, client->main_gc, 12, 12,
                      (uint16_t)(width - 24), (uint16_t)(height - 24));
            log_event(client, "\"event\":\"repaint\",\"window\":%u,\"width\":%u,"
                              "\"height\":%u",
                      window, width, height);
        }
        break;
    }
    case EVENT_CLIENT_MESSAGE: {
        uint32_t window = get32(event + 4);
        uint32_t message_type = get32(event + 8);
        uint32_t data0 = get32(event + 12);
        log_event(client, "\"event\":\"client_message\",\"synthetic\":%s,"
                          "\"format\":%u,\"window\":%u,\"type\":%u,\"data0\":%u,"
                          "\"data1\":%u",
                  (event[0] & 0x80u) != 0 ? "true" : "false", event[1], window,
                  message_type, data0, get32(event + 16));
        if (client->atom_wm_protocols != 0 && message_type == client->atom_wm_protocols &&
            data0 == client->atom_wm_delete_window) {
            client->close_requested = true;
            log_event(client, "\"event\":\"delete_window\",\"window\":%u", window);
        }
        break;
    }
    default:
        break;
    }
}

/* Read exactly one X11 packet; returns the packet type or -1 on EOF. */
static int read_packet(struct client *client, uint8_t *out, size_t capacity) {
    if (!read_exact(client->fd, out, 4)) {
        return -1;
    }
    size_t total = 32;
    size_t have = 4;
    if (out[0] == 1) {
        /* Replies put the length in bytes 4..8; it counts 4-byte units past
         * the first 32 bytes.  Bytes 2..4 are the sequence number. */
        if (!read_exact(client->fd, out + 4, 4)) {
            return -1;
        }
        have = 8;
        total = 32 + (size_t)get32(out + 4) * 4u;
    }
    if (total > capacity) {
        return -1;
    }
    if (!read_exact(client->fd, out + have, total - have)) {
        return -1;
    }
    return out[0];
}

/* ------------------------------------------------------------- properties */

/* InternAtom is the one synchronous round trip this client makes.  Earlier
 * requests (map, attributes) produce events rather than replies, so read up to
 * the reply and log whatever arrives in between. */
static uint32_t intern_atom(struct client *client, const char *name) {
    size_t length = strlen(name);
    size_t padded = (length + 3u) & ~(size_t)3u;
    uint8_t request[128];
    memset(request, 0, sizeof(request));
    request[0] = OP_INTERN_ATOM;
    put16(request + 2, (uint16_t)((8u + padded) / 4u));
    put16(request + 4, (uint16_t)length);
    memcpy(request + 8, name, length);
    if (!write_all(client->fd, request, 8 + padded)) {
        return 0;
    }
    for (int attempt = 0; attempt < 64; attempt++) {
        uint8_t reply[256];
        int type = read_packet(client, reply, sizeof(reply));
        if (type < 0) {
            return 0;
        }
        if (type == 1) {
            return get32(reply + 8);
        }
        if (type == 0) {
            log_event(client, "\"event\":\"error\",\"code\":%u,\"request\":%u",
                      reply[1], (uint16_t)(reply[10] | (reply[11] << 8)));
            return 0;
        }
        event_from_bytes(client, reply);
    }
    return 0;
}

static void set_atom_property(struct client *client, uint32_t window,
                              uint32_t property, uint32_t value) {
    uint8_t request[28];
    memset(request, 0, sizeof(request));
    request[0] = OP_CHANGE_PROPERTY;
    request[1] = 0; /* Replace */
    put16(request + 2, 7);
    put32(request + 4, window);
    put32(request + 8, property);
    put32(request + 12, ATOM_ATOM);
    request[16] = 32; /* format */
    put32(request + 20, 1); /* one atom */
    put32(request + 24, value);
    write_all(client->fd, request, sizeof(request));
}

/* ICCCM 2.0 close: WM_DELETE_WINDOW in WM_PROTOCOLS is how the client tells
 * the host that it wants a normal close instead of connection loss. */
static void declare_delete_window(struct client *client, uint32_t window) {
    client->atom_wm_protocols = intern_atom(client, "WM_PROTOCOLS");
    client->atom_wm_delete_window = intern_atom(client, "WM_DELETE_WINDOW");
    uint32_t transient_for = intern_atom(client, "WM_TRANSIENT_FOR");
    log_event(client, "\"event\":\"protocols\",\"wm_protocols\":%u,"
                      "\"wm_delete_window\":%u,\"wm_transient_for\":%u",
              client->atom_wm_protocols, client->atom_wm_delete_window,
              transient_for);
    if (client->atom_wm_protocols == 0 || client->atom_wm_delete_window == 0) {
        return;
    }
    set_atom_property(client, window, client->atom_wm_protocols,
                      client->atom_wm_delete_window);
    log_event(client, "\"event\":\"delete_window_declared\",\"window\":%u",
              window);
}

static void declare_transient_for(struct client *client, uint32_t window,
                                  uint32_t owner) {
    if (client->atom_wm_transient_for == 0) {
        client->atom_wm_transient_for = intern_atom(client, "WM_TRANSIENT_FOR");
    }
    if (client->atom_wm_transient_for == 0) {
        return;
    }
    set_atom_property(client, window, client->atom_wm_transient_for, owner);
    log_event(client, "\"event\":\"transient_for\",\"window\":%u,\"owner\":%u",
              window, owner);
}

/* ---------------------------------------------------------------- colours */

static void parse_color(const char *text, double rgb[3]) {
    unsigned int value = 0;
    if (text != NULL) {
        sscanf(text, "%x", &value);
    }
    rgb[0] = ((value >> 16) & 0xffu) / 255.0;
    rgb[1] = ((value >> 8) & 0xffu) / 255.0;
    rgb[2] = (value & 0xffu) / 255.0;
}

static bool shape_query_extensions(struct client *client, const char *name,
                                   uint8_t *major) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    size_t length = strlen(name);
    size_t padded = (length + 3u) & ~3u;
    request[0] = OP_QUERY_EXTENSION;
    put16(request + 2, (uint16_t)(2 + padded / 4));
    put16(request + 4, (uint16_t)length);
    memcpy(request + 8, name, length);
    if (!write_all(client->fd, request, 8 + padded)) {
        return false;
    }
    uint8_t reply[64];
    if (read_packet(client, reply, sizeof(reply)) != 1) {
        return false;
    }
    if (reply[8] != 1) {
        return false;
    }
    *major = reply[9];
    return true;
}

static void shape_demo_apply(struct client *client, uint8_t major, int width,
                             int height, int inset) {
    uint32_t pixmap = new_id(client);
    uint32_t gc = new_id(client);
    create_pixmap(client, pixmap, client->root, (uint16_t)width, (uint16_t)height);
    uint32_t gc_values[2] = {3u, 1u};
    create_gc_values(client, gc, pixmap, GC_FUNCTION | GC_FOREGROUND, gc_values, 2);
    poly_fill_arc(client, pixmap, gc, (int16_t)inset, (int16_t)inset,
                  (uint16_t)(width - 2 * inset), (uint16_t)(height - 2 * inset), 0,
                  360 * 64);
    shape_mask(client, major, client->main_window, pixmap);
    log_event(client,
              "\"event\":\"shape_applied\",\"window\":%u,\"pixmap\":%u,"
              "\"inset\":%d",
              client->main_window, pixmap, inset);
}

static int shape_demo_loop(struct client *client, int width, int height, int inset,
                           int exit_after_ms) {
    uint8_t major = 0;
    if (!shape_query_extensions(client, "SHAPE", &major)) {
        log_event(client, "\"event\":\"shape_missing\"");
        return 1;
    }
    uint32_t back = new_id(client);
    uint32_t front = new_id(client);
    uint32_t back_gc = new_id(client);
    uint32_t front_gc = new_id(client);
    uint32_t back_color = 0x00337744u;
    uint32_t front_color = 0x002233CCu;
    uint32_t back_values[2] = {back_color, WATCH_MASK};
    uint32_t front_values[2] = {front_color, WATCH_MASK};
    create_window(client, back, client->root, 0, 0, (uint16_t)width,
                  (uint16_t)height, 0, 1, 0, CW_BACK_PIXEL | CW_EVENT_MASK,
                  back_values, 2);
    create_window(client, front, client->root, 0, 0, (uint16_t)width,
                  (uint16_t)height, 0, 1, 0, CW_BACK_PIXEL | CW_EVENT_MASK,
                  front_values, 2);
    create_gc(client, back_gc, back, back_color);
    create_gc(client, front_gc, front, front_color);
    poly_fill(client, back, back_gc, 0, 0, (uint16_t)width, (uint16_t)height);
    poly_fill(client, front, front_gc, 0, 0, (uint16_t)width, (uint16_t)height);
    map_window(client, back);
    map_window(client, front);
    client->main_window = front;
    log_event(client,
              "\"event\":\"shape_setup\",\"root\":%u,\"back\":%u,\"front\":%u,"
              "\"geometry\":\"%d,%d\"",
              client->root, back, front, width, height);
    log_event(client, "\"event\":\"mapped\",\"back\":%u,\"front\":%u", back,
              front);

    uint64_t start = now_ms();
    bool running = true;
    while (running && now_ms() - start < (uint64_t)exit_after_ms) {
        struct pollfd fds[2] = {{.fd = client->fd, .events = POLLIN},
                                {.fd = STDIN_FILENO, .events = POLLIN}};
        int ready = poll(fds, 2, 20);
        if (ready <= 0) {
            continue;
        }
        if (fds[1].revents & (POLLIN | POLLHUP)) {
            char line[64];
            ssize_t got = read(STDIN_FILENO, line, sizeof(line) - 1);
            if (got <= 0) {
                running = false;
                continue;
            }
            line[got] = '\0';
            if (strstr(line, "apply") != NULL) {
                shape_demo_apply(client, major, width, height, inset);
            } else if (strstr(line, "quit") != NULL) {
                running = false;
            }
        }
        if (fds[0].revents & POLLIN) {
            uint8_t packet[256];
            int type = read_packet(client, packet, sizeof(packet));
            if (type < 0) {
                log_event(client, "\"event\":\"connection_closed\"");
                break;
            }
            if (type == 0) {
                log_event(client, "\"event\":\"error\",\"code\":%u,"
                                  "\"request\":%u",
                          packet[1], (uint16_t)(packet[10] | (packet[11] << 8)));
                continue;
            }
            if (type == 1) {
                continue;
            }
            event_from_bytes(client, packet);
        }
    }
    log_event(client, "\"event\":\"closing\"");
    close(client->fd);
    if (client->log != NULL) {
        fclose(client->log);
    }
    return 0;
}

/* A circle mask leaves every corner and the centre outside the shape, so the
 * window is only reachable by its geometry (C-145, C-167). */
static void shape_main_circle(struct client *client, uint8_t major, int x,
                              int y, int radius) {
    uint32_t pixmap = new_id(client);
    uint32_t gc = new_id(client);
    create_pixmap(client, pixmap, client->root, client->main_width,
                  client->main_height);
    uint32_t gc_values[2] = {3u, 1u};
    create_gc_values(client, gc, pixmap, GC_FUNCTION | GC_FOREGROUND, gc_values, 2);
    poly_fill_arc(client, pixmap, gc, (int16_t)(x - radius),
                  (int16_t)(y - radius), (uint16_t)(2 * radius),
                  (uint16_t)(2 * radius), 0, 360 * 64);
    shape_mask(client, major, client->main_window, pixmap);
    log_event(client,
              "\"event\":\"shape_applied\",\"window\":%u,\"pixmap\":%u,"
              "\"x\":%d,\"y\":%d,\"radius\":%d",
              client->main_window, pixmap, x, y, radius);
}


/* ------------------------------------------------------------ render demo */

static void write_request(struct client *client, const uint8_t *request,
                          size_t length) {
    if (!write_all(client->fd, request, length)) {
        fprintf(stderr, "x11-app: write failed\n");
    }
}

static bool render_query_version(struct client *client, uint8_t major,
                                 uint32_t *reply_major,
                                 uint32_t *reply_minor) {
    uint8_t request[12];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = RENDER_QUERY_VERSION;
    put16(request + 2, 3);
    put32(request + 4, 0);
    put32(request + 8, 11);
    write_request(client, request, sizeof(request));
    uint8_t reply[64];
    if (read_packet(client, reply, sizeof(reply)) != 1) {
        return false;
    }
    *reply_major = get32(reply + 8);
    *reply_minor = get32(reply + 12);
    return true;
}

struct pict_formats {
    uint32_t xrgb24;
    uint32_t a8;
};

static bool render_query_formats(struct client *client, uint8_t major,
                                 struct pict_formats *formats) {
    uint8_t request[4] = {major, RENDER_QUERY_PICT_FORMATS, 1, 0};
    write_request(client, request, sizeof(request));
    static uint8_t reply[4096];
    if (read_packet(client, reply, sizeof(reply)) != 1) {
        return false;
    }
    uint32_t num_formats = get32(reply + 8);
    size_t cursor = 32;
    uint32_t a8 = 0;
    for (uint32_t index = 0; index < num_formats; index++) {
        uint32_t id = get32(reply + cursor);
        uint8_t depth = reply[cursor + 5];
        uint16_t red_mask = (uint16_t)(reply[cursor + 10] |
                                       (reply[cursor + 11] << 8));
        uint16_t alpha_mask = (uint16_t)(reply[cursor + 22] |
                                         (reply[cursor + 23] << 8));
        if (depth == 8 && alpha_mask == 0xffu) {
            a8 = id;
        }
        if (depth == 24 && red_mask == 0xffu && alpha_mask == 0 && red_mask != 0) {
            /* XRGB24 is confirmed through the screen visual mapping below. */
        }
        cursor += 28;
    }
    /* Screens follow the format table: depth 24 maps the root visual. */
    uint32_t num_depths = get32(reply + cursor);
    cursor += 8; /* num_depths and fallback */
    uint32_t xrgb24 = 0;
    for (uint32_t depth_index = 0; depth_index < num_depths; depth_index++) {
        uint8_t depth = reply[cursor];
        uint16_t visuals = (uint16_t)(reply[cursor + 2] |
                                      (reply[cursor + 3] << 8));
        cursor += 8;
        for (uint16_t visual_index = 0; visual_index < visuals; visual_index++) {
            uint32_t visual = get32(reply + cursor);
            uint32_t format = get32(reply + cursor + 4);
            if (depth == 24 && visual == 0x21u) {
                xrgb24 = format;
            }
            cursor += 8;
        }
    }
    if (xrgb24 == 0 || a8 == 0) {
        return false;
    }
    formats->xrgb24 = xrgb24;
    formats->a8 = a8;
    return true;
}

static void render_create_picture(struct client *client, uint8_t major,
                                  uint32_t picture, uint32_t drawable,
                                  uint32_t format) {
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = RENDER_CREATE_PICTURE;
    put16(request + 2, 5);
    put32(request + 4, picture);
    put32(request + 8, drawable);
    put32(request + 12, format);
    put32(request + 16, 0);
    write_request(client, request, sizeof(request));
}

static void render_fill_rectangles(struct client *client, uint8_t major,
                                   uint32_t picture, uint32_t color,
                                   int16_t x, int16_t y, uint16_t width,
                                   uint16_t height) {
    uint8_t request[28];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = RENDER_FILL_RECTANGLES;
    put16(request + 2, 7);
    request[4] = RENDER_OP_SRC;
    put32(request + 8, picture);
    /* COLOR is premultiplied CARD16 channels. */
    put16(request + 12, (uint16_t)(((color >> 16) & 0xffu) * 257u));
    put16(request + 14, (uint16_t)(((color >> 8) & 0xffu) * 257u));
    put16(request + 16, (uint16_t)((color & 0xffu) * 257u));
    put16(request + 18, 0xffffu);
    put16(request + 20, (uint16_t)x);
    put16(request + 22, (uint16_t)y);
    put16(request + 24, width);
    put16(request + 26, height);
    write_request(client, request, sizeof(request));
}

static void render_create_solid(struct client *client, uint8_t major,
                                uint32_t picture, uint16_t red, uint16_t green,
                                uint16_t blue, uint16_t alpha) {
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = RENDER_CREATE_SOLID_FILL;
    put16(request + 2, 4);
    put32(request + 4, picture);
    put16(request + 8, red);
    put16(request + 10, green);
    put16(request + 12, blue);
    put16(request + 14, alpha);
    write_request(client, request, sizeof(request));
}

static int32_t fixed16(double value) {
    return (int32_t)(value * 65536.0);
}

static void render_trapezoid(struct client *client, uint8_t major, uint32_t src,
                             uint32_t dst, uint32_t a8_format) {
    uint8_t request[64];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = RENDER_TRAPEZOIDS;
    put16(request + 2, 16); /* header plus one 40-byte trap */
    request[4] = RENDER_OP_OVER;
    put32(request + 8, src);
    put32(request + 12, dst);
    put32(request + 16, a8_format);
    put16(request + 20, 2); /* src_x: floored upper-left of the first trap */
    put16(request + 22, 2); /* src_y */
    const double values[10] = {
        2.0, 9.0,                             /* top, bottom */
        2.0 + 33.0 / 64.0, 2.0,               /* left p1 */
        2.0 + 33.0 / 64.0, 9.0,               /* left p2 */
        12.0, 2.0,                            /* right p1 */
        10.0, 9.0,                            /* right p2 */
    };
    for (int index = 0; index < 10; index++) {
        put32(request + 24 + (size_t)index * 4, (uint32_t)fixed16(values[index]));
    }
    write_request(client, request, sizeof(request));
}

static uint32_t render_get_pixel(struct client *client, uint32_t window, int16_t x,
                              int16_t y) {
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = 73; /* GetImage */
    request[1] = 2;  /* ZPixmap */
    put16(request + 2, 5);
    put32(request + 4, window);
    put16(request + 8, (uint16_t)x);
    put16(request + 10, (uint16_t)y);
    put16(request + 12, 1);
    put16(request + 14, 1);
    put32(request + 16, 0xffffffffu);
    write_request(client, request, sizeof(request));
    static uint8_t reply[64];
    if (read_packet(client, reply, sizeof(reply)) != 1) {
        return 0xffffffffu;
    }
    return get32(reply + 32);
}

static int render_demo_loop(struct client *client, int exit_after_ms) {
    uint8_t major = 0;
    if (!shape_query_extensions(client, "RENDER", &major)) {
        log_event(client, "\"event\":\"render_unavailable\"");
        uint64_t start = now_ms();
        while (now_ms() - start < (uint64_t)exit_after_ms) {
            struct pollfd fds[2] = {{.fd = client->fd, .events = POLLIN},
                                    {.fd = STDIN_FILENO, .events = POLLIN}};
            int ready = poll(fds, 2, 20);
            if (ready <= 0) {
                continue;
            }
            if (fds[1].revents & (POLLIN | POLLHUP)) {
                return 0;
            }
            if (fds[0].revents & POLLIN) {
                uint8_t packet[256];
                int type = read_packet(client, packet, sizeof(packet));
                if (type < 0) {
                    return 0;
                }
                if (type == 0) {
                    log_event(client, "\"event\":\"error\",\"code\":%u,"
                                      "\"request\":%u",
                              packet[1],
                              (uint16_t)(packet[10] | (packet[11] << 8)));
                }
            }
        }
        return 0;
    }
    uint32_t version_major = 0;
    uint32_t version_minor = 0;
    if (!render_query_version(client, major, &version_major, &version_minor) ||
        version_major != 0 || version_minor != 11) {
        log_event(client, "\"event\":\"render_version_mismatch\"");
        return 1;
    }
    struct pict_formats formats = {0};
    if (!render_query_formats(client, major, &formats)) {
        log_event(client, "\"event\":\"render_formats_missing\"");
        return 1;
    }
    uint32_t window = new_id(client);
    uint32_t picture = new_id(client);
    uint32_t background = 0;
    create_window(client, window, client->root, 0, 0, 16, 12, 0, 1, 0,
                  CW_BACK_PIXEL, &background, 1);
    map_window(client, window);
    render_create_picture(client, major, picture, window, formats.xrgb24);
    render_fill_rectangles(client, major, picture, 0x0000ffu, 0, 0, 16, 12);
    client->main_window = window;
    log_event(client, "\"event\":\"render_ready\",\"window\":%u,\"picture\":%u,"
                      "\"xrgb24\":%u,\"a8\":%u",
              window, picture, formats.xrgb24, formats.a8);
    log_event(client, "\"event\":\"render_readback\",\"phase\":\"before\","
                      "\"p0\":%u,\"p2\":%u,\"p4\":%u",
              render_get_pixel(client, window, 0, 4),
              render_get_pixel(client, window, 2, 4),
              render_get_pixel(client, window, 4, 4));

    uint64_t start = now_ms();
    bool applied = false;
    while (now_ms() - start < (uint64_t)exit_after_ms) {
        struct pollfd fds[2] = {{.fd = client->fd, .events = POLLIN},
                                {.fd = STDIN_FILENO, .events = POLLIN}};
        int ready = poll(fds, 2, 20);
        if (ready <= 0) {
            continue;
        }
        if (fds[1].revents & (POLLIN | POLLHUP)) {
            char line[64];
            ssize_t got = read(STDIN_FILENO, line, sizeof(line) - 1);
            if (got <= 0) {
                break;
            }
            line[got] = '\0';
            if (!applied && strstr(line, "apply") != NULL) {
                uint32_t solid = new_id(client);
                render_create_solid(client, major, solid, 0xffffu, 0, 0, 0xffffu);
                render_trapezoid(client, major, solid, picture, formats.a8);
                applied = true;
                log_event(client, "\"event\":\"render_applied\",\"solid\":%u",
                          solid);
                log_event(client, "\"event\":\"render_readback\",\"phase\":\"after\","
                                  "\"p0\":%u,\"p2\":%u,\"p4\":%u",
                          render_get_pixel(client, window, 0, 4),
                          render_get_pixel(client, window, 2, 4),
                          render_get_pixel(client, window, 4, 4));
            } else if (strstr(line, "quit") != NULL) {
                break;
            }
        }
        if (fds[0].revents & POLLIN) {
            uint8_t packet[256];
            int type = read_packet(client, packet, sizeof(packet));
            if (type < 0) {
                break;
            }
            if (type == 0) {
                log_event(client, "\"event\":\"error\",\"code\":%u,"
                                  "\"request\":%u",
                          packet[1], (uint16_t)(packet[10] | (packet[11] << 8)));
            }
        }
    }
    if (!applied) {
        log_event(client, "\"event\":\"render_not_applied\"");
        return 1;
    }
    log_event(client, "\"event\":\"closing\"");
    close(client->fd);
    if (client->log != NULL) {
        fclose(client->log);
    }
    return 0;
}

/* ---------------------------------------------- ABI v2 transparency fixture */

/* One depth-32 ARGB top-level of the ARGB UAT.  The two known views use the
 * same patch layout; only the opaque marker colour and the half-alpha patch
 * differ, so a replacement window over the same background is unambiguous. */
struct argb_window {
    uint32_t id;
    uint32_t gc;
    uint32_t colormap;
    int x;
    int y;
    uint16_t width;
    uint16_t height;
    int view;
};

static uint32_t argb_view_pixel(int view, int x, int y) {
    /* Memory order B, G, R, A; colour channels are premultiplied. */
    if (x >= 16 && x < 112 && y >= 16 && y < 96) {
        return 0x00000000u; /* clear patch */
    }
    if (x >= 16 && x < 112 && y >= 112 && y < 176) {
        return view == 1 ? 0x80800000u : 0x00000000u; /* half-alpha red */
    }
    if (x >= 128 && x < 200 && y >= 16 && y < 88) {
        return view == 1 ? 0xffff00ffu : 0xff00ff00u; /* opaque marker */
    }
    return 0xff202428u; /* opaque base */
}

static void create_colormap_visual(struct client *client, uint32_t colormap,
                                   uint32_t visual) {
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = OP_CREATE_COLORMAP;
    request[1] = 0; /* AllocNone */
    put16(request + 2, 4);
    put32(request + 4, colormap);
    put32(request + 8, client->root);
    put32(request + 12, visual);
    write_all(client->fd, request, sizeof(request));
}

static void create_window_visual(struct client *client, uint32_t window,
                                 int16_t x, int16_t y, uint16_t width,
                                 uint16_t height, uint8_t depth, uint32_t visual,
                                 uint32_t mask, const uint32_t *values,
                                 size_t count) {
    uint8_t request[64];
    memset(request, 0, sizeof(request));
    request[0] = OP_CREATE_WINDOW;
    request[1] = depth;
    put16(request + 2, (uint16_t)(8 + count));
    put32(request + 4, window);
    put32(request + 8, client->root);
    put16(request + 12, (uint16_t)x);
    put16(request + 14, (uint16_t)y);
    put16(request + 16, width);
    put16(request + 18, height);
    put16(request + 20, 0); /* border */
    put16(request + 22, 1); /* InputOutput */
    put32(request + 24, visual);
    put32(request + 28, mask);
    for (size_t index = 0; index < count; index++) {
        put32(request + 32 + index * 4, values[index]);
    }
    write_all(client->fd, request, 32 + count * 4);
}

static bool put_image_rows(struct client *client, const struct argb_window *window,
                           uint16_t dst_y, uint16_t rows) {
    size_t stride = (size_t)window->width * 4u;
    size_t length = stride * rows;
    size_t units = (24u + length) / 4u;
    if (units > PUT_IMAGE_MAX_UNITS) {
        return false;
    }
    uint8_t *request = malloc(24u + length);
    if (request == NULL) {
        return false;
    }
    memset(request, 0, 24);
    request[0] = OP_PUT_IMAGE;
    request[1] = 2; /* ZPixmap */
    put16(request + 2, (uint16_t)units);
    put32(request + 4, window->id);
    put32(request + 8, window->gc);
    put16(request + 12, window->width);
    put16(request + 14, rows);
    put16(request + 16, 0);
    put16(request + 18, dst_y);
    request[20] = 0;  /* left pad */
    request[21] = 32; /* depth */
    for (uint16_t row = 0; row < rows; row++) {
        for (uint16_t column = 0; column < window->width; column++) {
            put32(request + 24 + (size_t)row * stride + (size_t)column * 4u,
                  argb_view_pixel(window->view, column, (int)dst_y + row));
        }
    }
    bool ok = write_all(client->fd, request, 24u + length);
    free(request);
    return ok;
}

static bool argb_paint(struct client *client, const struct argb_window *window) {
    size_t stride = (size_t)window->width * 4u;
    if (stride == 0 || stride > PUT_IMAGE_MAX_UNITS * 4u - 40u) {
        return false;
    }
    uint16_t max_rows = (uint16_t)((PUT_IMAGE_MAX_UNITS * 4u - 40u) / stride);
    if (max_rows == 0) {
        max_rows = 1;
    }
    for (uint16_t y = 0; y < window->height;) {
        uint16_t rows =
            (uint16_t)(window->height - y < max_rows ? window->height - y : max_rows);
        if (!put_image_rows(client, window, y, rows)) {
            return false;
        }
        y = (uint16_t)(y + rows);
    }
    log_event(client,
              "\"event\":\"argb_paint\",\"window\":%u,\"view\":%d,\"width\":%u,"
              "\"height\":%u",
              window->id, window->view, window->width, window->height);
    return true;
}

static bool argb_setup_window(struct client *client, struct argb_window *window,
                              int view, int x, int y, int width, int height) {
    window->view = view;
    window->x = x;
    window->y = y;
    window->width = (uint16_t)width;
    window->height = (uint16_t)height;
    window->colormap = new_id(client);
    create_colormap_visual(client, window->colormap, client->argb_visual);
    window->id = new_id(client);
    /* CWBackPixel, CWEventMask and CWColormap, in value-mask bit order. */
    uint32_t values[3] = {0, WATCH_MASK, window->colormap};
    create_window_visual(client, window->id, (int16_t)x, (int16_t)y,
                         (uint16_t)width, (uint16_t)height, 32,
                         client->argb_visual,
                         CW_BACK_PIXEL | CW_EVENT_MASK | CW_COLORMAP, values, 3);
    window->gc = new_id(client);
    create_gc(client, window->gc, window->id, 0);
    map_window(client, window->id);
    if (!argb_paint(client, window)) {
        log_event(client, "\"event\":\"argb_paint_failed\",\"window\":%u",
                  window->id);
        return false;
    }
    log_event(client,
              "\"event\":\"argb_mapped\",\"window\":%u,\"view\":%d,\"x\":%d,"
              "\"y\":%d,\"width\":%u,\"height\":%u,\"depth\":32,\"visual\":%u",
              window->id, view, x, y, width, height, client->argb_visual);
    return true;
}

static int argb_loop(struct client *client, int view, const char *second_geometry,
                     int exit_after_ms, int x, int y, int width, int height) {
    if (client->argb_visual == 0) {
        log_event(client, "\"event\":\"argb_visual_missing\"");
        return 1;
    }
    log_event(client, "\"event\":\"argb_setup\",\"argb_visual\":%u",
              client->argb_visual);
    struct argb_window windows[2];
    signal(SIGTERM, terminate_on_signal);
    signal(SIGINT, terminate_on_signal);
    size_t count = 0;
    if (!argb_setup_window(client, &windows[count++], view, x, y, width, height)) {
        return 1;
    }
    if (second_geometry != NULL) {
        int second_x = 0;
        int second_y = 0;
        int second_width = 0;
        int second_height = 0;
        if (sscanf(second_geometry, "%d,%d,%d,%d", &second_x, &second_y,
                   &second_width, &second_height) != 4 ||
            second_width <= 0 || second_height <= 0) {
            log_event(client, "\"event\":\"argb_second_invalid\"");
            return 2;
        }
        if (!argb_setup_window(client, &windows[count++], view == 1 ? 2 : 1,
                               second_x, second_y, second_width, second_height)) {
            return 1;
        }
    }
    uint64_t start = now_ms();
    while (!interrupted && now_ms() - start < (uint64_t)exit_after_ms) {
        struct pollfd pfd = {.fd = client->fd, .events = POLLIN};
        int ready = poll(&pfd, 1, 20);
        if (ready <= 0) {
            continue;
        }
        uint8_t packet[256];
        int type = read_packet(client, packet, sizeof(packet));
        if (type < 0) {
            break;
        }
        if (type == 0) {
            log_event(client, "\"event\":\"error\",\"code\":%u,\"request\":%u",
                      packet[1], (uint16_t)(packet[10] | (packet[11] << 8)));
            continue;
        }
        if (type == 1) {
            continue;
        }
        uint8_t event_type = packet[0] & 0x7f;
        if (event_type == EVENT_BUTTON_PRESS || event_type == EVENT_BUTTON_RELEASE) {
            log_event(client,
                      "\"event\":\"button\",\"kind\":\"%s\",\"button\":%u,"
                      "\"event_window\":%u,\"root_x\":%d,\"root_y\":%d",
                      event_type == EVENT_BUTTON_PRESS ? "press" : "release",
                      packet[1], get32(packet + 12), get16(packet + 20),
                      get16(packet + 22));
            continue;
        }
        if (event_type != EVENT_CONFIGURE_NOTIFY) {
            continue;
        }
        uint32_t window_id = get32(packet + 4);
        uint16_t new_width = (uint16_t)get16(packet + 20);
        uint16_t new_height = (uint16_t)get16(packet + 22);
        for (size_t index = 0; index < count; index++) {
            if (windows[index].id != window_id || new_width == 0 ||
                new_height == 0) {
                continue;
            }
            windows[index].x = get16(packet + 16);
            windows[index].y = get16(packet + 18);
            windows[index].width = new_width;
            windows[index].height = new_height;
            log_event(client,
                      "\"event\":\"configure_notify\",\"window\":%u,\"x\":%d,"
                      "\"y\":%d,\"width\":%u,\"height\":%u",
                      window_id, windows[index].x, windows[index].y, new_width,
                      new_height);
            if (!argb_paint(client, &windows[index])) {
                log_event(client, "\"event\":\"argb_paint_failed\",\"window\":%u",
                          window_id);
            }
            log_event(client, "\"event\":\"repaint\",\"window\":%u,\"width\":%u,"
                              "\"height\":%u",
                      window_id, new_width, new_height);
            break;
        }
    }
    log_event(client, "\"event\":\"closing\"");
    close(client->fd);
    if (client->log != NULL) {
        fclose(client->log);
    }
    return 0;
}

int main(int argc, char *argv[]) {
    struct client client = {0};
    const char *socket_path = NULL;
    const char *cookie_hex = NULL;
    const char *log_path = NULL;
    int main_x = 80;
    int main_y = 120;
    int main_w = 320;
    int main_h = 240;
    int popup_x = 200;
    int popup_y = 220;
    int popup_w = 160;
    int popup_h = 120;
    int popup_delay_ms = 500;
    int exit_after_ms = 6000;
    int map_delay_ms = 0;
    int dialog_x = -1;
    int dialog_y = 0;
    int dialog_w = 0;
    int dialog_h = 0;
    int shape_circle_x = 0;
    int shape_circle_y = 0;
    int shape_circle_radius = 0;
    uint8_t shape_major = 0;
    bool shape_available = false;
    int argb_view = 0;
    const char *argb_second = NULL;
    client.main_color[0] = 0.0;
    client.main_color[1] = 0.3;
    client.main_color[2] = 0.9;
    client.popup_color[0] = 0.9;
    client.popup_color[1] = 0.1;
    client.popup_color[2] = 0.1;
    static const struct option options[] = {
        {"socket", required_argument, NULL, 's'},
        {"cookie", required_argument, NULL, 'c'},
        {"log", required_argument, NULL, 'l'},
        {"main", required_argument, NULL, 'm'},
        {"popup", required_argument, NULL, 'p'},
        {"main-color", required_argument, NULL, 'M'},
        {"popup-color", required_argument, NULL, 'P'},
        {"popup-delay-ms", required_argument, NULL, 'd'},
        {"exit-after-ms", required_argument, NULL, 'e'},
        {"map-delay-ms", required_argument, NULL, 'L'},
        {"no-popup", no_argument, NULL, 'n'},
        {"protocols", required_argument, NULL, 'W'},
        {"dialog", required_argument, NULL, 'D'},
        {"shape-demo", no_argument, NULL, 'S'},
        {"shape-inset", required_argument, NULL, 'i'},
        {"shape-size", required_argument, NULL, 'z'},
        {"main-shape-circle", required_argument, NULL, 'O'},
        {"render-demo", no_argument, NULL, 'R'},
        {"argb-view", required_argument, NULL, 'V'},
        {"argb-second", required_argument, NULL, 'Q'},
        {NULL, 0, NULL, 0},
    };
    bool make_popup = true;
    bool declare_close = false;
    bool shape_demo = false;
    bool render_demo = false;
    int shape_inset = 20;
    int shape_width = 200;
    int shape_height = 200;
    int option = 0;
    while ((option = getopt_long(argc, argv, "", options, NULL)) != -1) {
        switch (option) {
        case 's': socket_path = optarg; break;
        case 'c': cookie_hex = optarg; break;
        case 'l': log_path = optarg; break;
        case 'm': sscanf(optarg, "%d,%d,%d,%d", &main_x, &main_y, &main_w, &main_h); break;
        case 'p': sscanf(optarg, "%d,%d,%d,%d", &popup_x, &popup_y, &popup_w,
                         &popup_h); break;
        case 'M': parse_color(optarg, client.main_color); break;
        case 'P': parse_color(optarg, client.popup_color); break;
        case 'd': popup_delay_ms = atoi(optarg); break;
        case 'e': exit_after_ms = atoi(optarg); break;
        case 'L': map_delay_ms = atoi(optarg); break;
        case 'n': make_popup = false; break;
        case 'W': declare_close = strcmp(optarg, "delete-window") == 0; break;
        case 'D': sscanf(optarg, "%d,%d,%d,%d", &dialog_x, &dialog_y, &dialog_w,
                         &dialog_h); break;
        case 'S': shape_demo = true; break;
        case 'i': shape_inset = atoi(optarg); break;
        case 'z': sscanf(optarg, "%d,%d", &shape_width, &shape_height); break;
        case 'O': sscanf(optarg, "%d,%d,%d", &shape_circle_x, &shape_circle_y,
                         &shape_circle_radius); break;
        case 'R': render_demo = true; break;
        case 'V': argb_view = atoi(optarg); break;
        case 'Q': argb_second = optarg; break;
        default: return 2;
        }
    }
    if (socket_path == NULL || cookie_hex == NULL) {
        fprintf(stderr, "usage: x11-app --socket PATH --cookie HEX [options]\n");
        return 2;
    }
    uint8_t cookie[64];
    size_t cookie_len = 0;
    size_t hex_len = strlen(cookie_hex);
    for (size_t i = 0; i + 1 < hex_len; i += 2) {
        unsigned int value = 0;
        if (sscanf(cookie_hex + i, "%2x", &value) != 1) {
            fprintf(stderr, "invalid cookie\n");
            return 2;
        }
        cookie[cookie_len++] = (uint8_t)value;
    }
    client.log = log_path != NULL ? fopen(log_path, "w") : NULL;
    if (client.log == NULL && log_path != NULL) {
        perror("log");
        return 1;
    }
    if (!connect_display(&client, socket_path, cookie, cookie_len)) {
        fprintf(stderr, "x11-app: connect/setup failed\n");
        return 1;
    }
    client.next_id = 1;
    if (shape_circle_radius > 0) {
        shape_available = shape_query_extensions(&client, "SHAPE", &shape_major);
    }
    if (argb_view != 0) {
        if (argb_view != 1 && argb_view != 2) {
            fprintf(stderr, "x11-app: --argb-view is 1 or 2\n");
            return 2;
        }
        return argb_loop(&client, argb_view, argb_second, exit_after_ms, main_x,
                         main_y, main_w, main_h);
    }
    if (render_demo) {
        return render_demo_loop(&client, 30000);
    }
    if (shape_demo) {
        return shape_demo_loop(&client, shape_width, shape_height, shape_inset, 30000);
    }
    client.main_window = new_id(&client);
    client.popup_window = new_id(&client);
    client.dialog_window = new_id(&client);
    client.main_gc = new_id(&client);
    client.popup_gc = new_id(&client);
    client.main_width = (uint16_t)main_w;
    client.main_height = (uint16_t)main_h;
    log_event(&client, "\"event\":\"setup\",\"root\":%u,\"main\":%u,\"popup\":%u",
              client.root, client.main_window, client.popup_window);

    uint32_t background = pack_color(client.main_color);
    uint32_t main_values[2] = {background, WATCH_MASK};
    create_window(&client, client.main_window, client.root, (int16_t)main_x,
                  (int16_t)main_y, (uint16_t)main_w, (uint16_t)main_h, 0, 1, 0,
                  CW_BACK_PIXEL | CW_EVENT_MASK, main_values, 2);
    if (map_delay_ms > 0) {
        struct timespec delay = {
            .tv_sec = map_delay_ms / 1000,
            .tv_nsec = (long)(map_delay_ms % 1000) * 1000000L,
        };
        while (nanosleep(&delay, &delay) != 0 && errno == EINTR) {
        }
    }
    map_window(&client, client.main_window);
    create_gc(&client, client.main_gc, client.main_window, background);
    poly_fill(&client, client.main_window, client.main_gc, 12, 12,
              (uint16_t)(main_w - 24), (uint16_t)(main_h - 24));
    log_event(&client, "\"event\":\"main_mapped\",\"geometry\":\"%d,%d,%d,%d\"",
              main_x, main_y, main_w, main_h);
    if (shape_circle_radius > 0) {
        if (shape_available) {
            shape_main_circle(&client, shape_major, shape_circle_x,
                              shape_circle_y, shape_circle_radius);
        } else {
            log_event(&client, "\"event\":\"shape_missing\"");
        }
    }

    if (declare_close) {
        declare_delete_window(&client, client.main_window);
    }
    if (dialog_w > 0 && dialog_h > 0) {
        /* A transient the host must place with the main window (C-167). */
        uint32_t dialog_values[1] = {WATCH_MASK};
        create_window(&client, client.dialog_window, client.root,
                      (int16_t)dialog_x, (int16_t)dialog_y, (uint16_t)dialog_w,
                      (uint16_t)dialog_h, 0, 1, 0, CW_EVENT_MASK, dialog_values, 1);
        declare_transient_for(&client, client.dialog_window, client.main_window);
        map_window(&client, client.dialog_window);
        log_event(&client, "\"event\":\"dialog_mapped\",\"geometry\":\"%d,%d,%d,%d\"",
                  dialog_x, dialog_y, dialog_w, dialog_h);
    }

    uint64_t start = now_ms();
    bool popup_pending = make_popup;
    uint8_t packet[256];
    while (now_ms() - start < (uint64_t)exit_after_ms) {
        if (popup_pending && now_ms() - start >= (uint64_t)popup_delay_ms) {
            popup_pending = false;
            uint32_t popup_color = pack_color(client.popup_color);
            uint32_t popup_values[3] = {popup_color, 1u, WATCH_MASK};
            create_window(&client, client.popup_window, client.root,
                          (int16_t)popup_x, (int16_t)popup_y, (uint16_t)popup_w,
                          (uint16_t)popup_h, 0, 1, 0,
                          CW_BACK_PIXEL | CW_OVERRIDE_REDIRECT | CW_EVENT_MASK,
                          popup_values, 3);
            map_window(&client, client.popup_window);
            create_gc(&client, client.popup_gc, client.popup_window, popup_color);
            poly_fill(&client, client.popup_window, client.popup_gc, 0, 0,
                      (uint16_t)popup_w, (uint16_t)popup_h);
            client.popup_mapped = true;
            log_event(&client, "\"event\":\"popup_mapped\",\"geometry\":\"%d,%d,%d,%d\"",
                      popup_x, popup_y, popup_w, popup_h);
        }
        struct pollfd pfd = {.fd = client.fd, .events = POLLIN};
        int timeout = 20;
        int ready = poll(&pfd, 1, timeout);
        if (ready <= 0) {
            continue;
        }
        int type = read_packet(&client, packet, sizeof(packet));
        if (type < 0) {
            log_event(&client, "\"event\":\"connection_closed\"");
            break;
        }
        if (type == 0) {
            log_event(&client, "\"event\":\"error\",\"code\":%u,\"request\":%u",
                      packet[1], (uint16_t)(packet[10] | (packet[11] << 8)));
            continue;
        }
        if (type == 1) {
            if (client.grab_pending) {
                client.grab_pending = false;
                client.grabbed = packet[1] == 0;
                log_event(&client, "\"event\":\"grab\",\"status\":%u", packet[1]);
            }
            continue;
        }
        event_from_bytes(&client, packet);
        if ((packet[0] & 0x7f) == EVENT_ENTER && !client.focus_set) {
            /* The compositor activated the X11 seat on pointer entry, so the
             * focus request is admissible now (C-22). */
            set_input_focus(&client, client.main_window, 2 /* Parent */);
            client.focus_set = true;
        }
        if ((packet[0] & 0x7f) == EVENT_BUTTON_PRESS && !client.grabbed &&
            !client.grab_pending && get32(packet + 12) == client.popup_window) {
            client.grab_pending = true;
            grab_pointer(&client, client.main_window);
            log_event(&client, "\"event\":\"grab_request\"");
        } else if ((packet[0] & 0x7f) == EVENT_BUTTON_RELEASE && client.grabbed) {
            ungrab_pointer(&client);
            client.grabbed = false;
            log_event(&client, "\"event\":\"ungrab\"");
        }
        if (client.close_requested) {
            /* The host asked for a normal close; this process retires itself
             * and its windows instead of being killed (C-167). */
            log_event(&client, "\"event\":\"normal_close\"");
            break;
        }
    }
    log_event(&client, "\"event\":\"closing\"");
    close(client.fd);
    if (client.log != NULL) {
        fclose(client.log);
    }
    return 0;
}
