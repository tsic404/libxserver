/*
 * Host-side X11 window operations (C-167).
 *
 * See host-xwm.h for the contract.  This file speaks the core X11 protocol the
 * library already serves; it imports no Xlib, XCB, wlroots or Wayland header so
 * the same object file is also driven by the headless CI carrier.
 */
#define _POSIX_C_SOURCE 200809L

#include "host-xwm.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define OP_CONFIGURE_WINDOW 12
#define OP_GET_GEOMETRY 14
#define OP_INTERN_ATOM 16
#define OP_GET_PROPERTY 20
#define OP_SEND_EVENT 25
#define OP_TRANSLATE_COORDINATES 40

#define ATOM_ATOM 4u
#define EVENT_CLIENT_MESSAGE 33
#define CW_WIDTH 4u
#define CW_HEIGHT 8u

#define MATCH_ANY 0u
/* ICCCM 2.0: a client declaring WM_DELETE_WINDOW in WM_PROTOCOLS is entitled
 * to a normal close instead of connection loss. */
#define WM_PROTOCOLS_NAME "WM_PROTOCOLS"
#define WM_DELETE_WINDOW_NAME "WM_DELETE_WINDOW"

#define AUTH_NAME "MIT-MAGIC-COOKIE-1"

/* A pathological server would stall the host forever; the pump keeps running
 * the library loop while this budget drains. */
#define PUMP_ATTEMPTS 300
#define PUMP_POLL_MS 25

/* Room for a GetProperty reply over a 64-atom request. */
#define REPLY_CAPACITY (32u + 64u * 4u)

struct host_xwm {
    int fd;
    host_xwm_pump_fn pump;
    void *pump_context;
    uint32_t root;
    uint32_t id_base;
    uint32_t id_mask;
    uint16_t sequence;
    uint32_t wm_protocols;
    uint32_t wm_delete_window;
    /* First error code the server reported for our requests, 0 when none. */
    uint8_t last_error;
    /* Set once the stream is unusable; later calls become no-ops. */
    bool broken;
    bool in_request;
};

/* ----------------------------------------------------------- byte handling */

static void put16(uint8_t *out, uint16_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)(value >> 8);
}

static void put32(uint8_t *out, uint32_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)((value >> 8) & 0xffu);
    out[2] = (uint8_t)((value >> 16) & 0xffu);
    out[3] = (uint8_t)(value >> 24);
}

static uint16_t get16(const uint8_t *in) {
    return (uint16_t)((uint16_t)in[0] | ((uint16_t)in[1] << 8));
}

static uint32_t get32(const uint8_t *in) {
    return (uint32_t)in[0] | ((uint32_t)in[1] << 8) | ((uint32_t)in[2] << 16) |
           ((uint32_t)in[3] << 24);
}

/* ------------------------------------------------------------ I/O plumbing */

static void pump_loop(struct host_xwm *xwm) {
    if (xwm->pump != NULL) {
        xwm->pump(xwm->pump_context);
    }
}

/* Read exactly `want` bytes, running the library loop between poll attempts:
 * the server only produces our reply while the host dispatches on its behalf. */
static bool read_full(struct host_xwm *xwm, uint8_t *buffer, size_t want) {
    size_t have = 0;
    int stalls = 0;
    while (have < want) {
        ssize_t got = read(xwm->fd, buffer + have, want - have);
        if (got > 0) {
            have += (size_t)got;
            stalls = 0;
            continue;
        }
        if (got == 0) {
            xwm->broken = true;
            return false;
        }
        if (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
            xwm->broken = true;
            return false;
        }
        pump_loop(xwm);
        struct pollfd poller = {.fd = xwm->fd, .events = POLLIN};
        int ready = poll(&poller, 1, PUMP_POLL_MS);
        if (ready < 0 && errno != EINTR) {
            xwm->broken = true;
            return false;
        }
        if (ready == 0 && ++stalls > PUMP_ATTEMPTS) {
            xwm->broken = true;
            return false;
        }
    }
    return true;
}

static bool write_full(struct host_xwm *xwm, const uint8_t *bytes, size_t length) {
    size_t sent = 0;
    int stalls = 0;
    while (sent < length) {
        ssize_t wrote = write(xwm->fd, bytes + sent, length - sent);
        if (wrote > 0) {
            sent += (size_t)wrote;
            stalls = 0;
            continue;
        }
        if (wrote < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
            xwm->broken = true;
            return false;
        }
        struct pollfd poller = {.fd = xwm->fd, .events = POLLOUT};
        int ready = poll(&poller, 1, PUMP_POLL_MS);
        if (ready < 0 && errno != EINTR) {
            xwm->broken = true;
            return false;
        }
        if (ready == 0 && ++stalls > PUMP_ATTEMPTS) {
            xwm->broken = true;
            return false;
        }
    }
    return true;
}

/* Send one request and return its answer sequence number. */
static uint16_t send_request(struct host_xwm *xwm, const uint8_t *request,
                             size_t length) {
    uint16_t sequence = xwm->sequence;
    if (!write_full(xwm, request, length)) {
        return 0;
    }
    xwm->sequence = (uint16_t)(xwm->sequence + 1u);
    return sequence;
}

/* Read messages until the reply for `sequence` arrives.  Events are discarded
 * (this connection selects no event mask) and errors end the round trip. */
static bool await_reply(struct host_xwm *xwm, uint16_t sequence, uint8_t *reply,
                        size_t reply_capacity, size_t *reply_length) {
    for (;;) {
        uint8_t header[32];
        if (!read_full(xwm, header, sizeof(header))) {
            return false;
        }
        uint8_t kind = (uint8_t)(header[0] & 0x7fu);
        size_t extra = 0;
        if (kind == 1) {
            extra = (size_t)get32(header + 4) * 4u;
        } else if (kind != 0 && (header[0] & 0x80u) != 0) {
            extra = (size_t)get32(header + 4) * 4u;
        }
        if (32u + extra > 4096u) {
            xwm->broken = true;
            return false;
        }
        uint8_t message[4096];
        memcpy(message, header, sizeof(header));
        if (extra > 0 && !read_full(xwm, message + 32, extra)) {
            return false;
        }
        if (kind == 0) {
            /* code, sequence, resource, minor opcode, major opcode */
            if (xwm->last_error == 0) {
                xwm->last_error = message[1];
            }
            return false;
        }
        if (kind != 1) {
            continue;
        }
        if (get16(message + 2) != sequence) {
            continue;
        }
        size_t total = 32u + extra;
        if (total > reply_capacity) {
            xwm->broken = true;
            return false;
        }
        memcpy(reply, message, total);
        if (reply_length != NULL) {
            *reply_length = total;
        }
        return true;
    }
}

/* ------------------------------------------------------------- setup */

static bool handle_setup(struct host_xwm *xwm, const uint8_t *cookie,
                         size_t cookie_len) {
    static const char auth_name[] = AUTH_NAME;
    size_t name_length = sizeof(auth_name) - 1u;
    size_t name_padded = (name_length + 3u) & ~(size_t)3u;
    size_t data_padded = (cookie_len + 3u) & ~(size_t)3u;
    size_t total = 12u + name_padded + data_padded;
    uint8_t *request = calloc(1, total);
    if (request == NULL) {
        return false;
    }
    request[0] = 'l'; /* little endian: the byte order every reply is read in */
    put16(request + 2, 11);
    put16(request + 4, 0);
    put16(request + 6, (uint16_t)name_length);
    put16(request + 8, (uint16_t)cookie_len);
    memcpy(request + 12, auth_name, name_length);
    memcpy(request + 12 + name_padded, cookie, cookie_len);
    bool written = write_full(xwm, request, total);
    free(request);
    if (!written) {
        return false;
    }

    uint8_t header[8];
    if (!read_full(xwm, header, sizeof(header))) {
        return false;
    }
    size_t rest = (size_t)get16(header + 6) * 4u;
    if (rest < 32u || rest > 65536u) {
        return false;
    }
    uint8_t *message = calloc(1, 8u + rest);
    if (message == NULL) {
        return false;
    }
    memcpy(message, header, sizeof(header));
    bool ok = read_full(xwm, message + 8, rest) && message[0] == 1;
    if (ok) {
        xwm->id_base = get32(message + 12);
        xwm->id_mask = get32(message + 16);
        uint16_t vendor_length = get16(message + 24);
        size_t vendor_padded = ((size_t)vendor_length + 3u) & ~(size_t)3u;
        size_t formats = message[29];
        size_t screen_start = 40u + vendor_padded + formats * 8u;
        ok = 8u + rest >= screen_start + 40u;
        if (ok) {
            xwm->root = get32(message + screen_start);
            xwm->sequence = 1; /* the first request after the setup handshake */
        }
    }
    free(message);
    return ok;
}

/* ------------------------------------------------------------ requests */

static uint32_t intern_atom(struct host_xwm *xwm, const char *name) {
    size_t length = strlen(name);
    size_t padded = (length + 3u) & ~(size_t)3u;
    size_t total = 8u + padded;
    uint8_t request[128];
    if (total > sizeof(request)) {
        return 0;
    }
    memset(request, 0, sizeof(request));
    request[0] = OP_INTERN_ATOM;
    request[1] = 0; /* create when absent: WM_PROTOCOLS is not predefined */
    put16(request + 2, (uint16_t)(total / 4u));
    put16(request + 4, (uint16_t)length);
    memcpy(request + 8, name, length);
    uint16_t sequence = send_request(xwm, request, total);
    if (sequence == 0) {
        return 0;
    }
    uint8_t reply[64];
    if (!await_reply(xwm, sequence, reply, sizeof(reply), NULL)) {
        return 0;
    }
    return get32(reply + 8);
}

uint32_t host_xwm_root(const struct host_xwm *xwm) {
    return xwm != NULL ? xwm->root : 0;
}

uint32_t host_xwm_child_at(struct host_xwm *xwm, int x, int y) {
    if (xwm == NULL || xwm->broken || xwm->root == 0) {
        return 0;
    }
    if (xwm->in_request) {
        return 0;
    }
    xwm->in_request = true;
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = OP_TRANSLATE_COORDINATES;
    put16(request + 2, 4);
    put32(request + 4, xwm->root); /* src_window: a root point ... */
    put32(request + 8, xwm->root); /* ... is expressed against the root */
    put16(request + 12, (uint16_t)(int16_t)x);
    put16(request + 14, (uint16_t)(int16_t)y);
    uint32_t child = 0;
    uint16_t sequence = send_request(xwm, request, sizeof(request));
    uint8_t reply[64];
    if (sequence != 0 &&
        await_reply(xwm, sequence, reply, sizeof(reply), NULL)) {
        child = get32(reply + 8);
    }
    xwm->in_request = false;
    return child;
}

/* GetGeometry (14) on one window: the geometry a root child reports about
 * itself, used to confirm the host identified the window it meant. */
static bool query_geometry(struct host_xwm *xwm, uint32_t window,
                           struct host_xwm_rect *out) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_GEOMETRY;
    put16(request + 2, 2);
    put32(request + 4, window);
    uint16_t sequence = send_request(xwm, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t reply[64];
    if (!await_reply(xwm, sequence, reply, sizeof(reply), NULL)) {
        return false;
    }
    /* root, x, y, width, height, border_width after the 8-byte prefix. */
    out->x = (int)(int16_t)get16(reply + 12);
    out->y = (int)(int16_t)get16(reply + 14);
    out->width = get16(reply + 16);
    out->height = get16(reply + 18);
    return true;
}

static bool rect_contains(const struct host_xwm_rect *rect, int x, int y) {
    if (x < rect->x || y < rect->y) {
        return false;
    }
    return (uint64_t)(x - rect->x) < rect->width &&
           (uint64_t)(y - rect->y) < rect->height;
}

/* Every point of the target is behind something: no probe can name it, so the
 * host reports that it cannot identify the window instead of guessing. */
static uint32_t probe_target(struct host_xwm *xwm,
                             const struct host_xwm_rect *occluders, size_t count,
                             const struct host_xwm_rect *target) {
    /* Probe the interior corners first, then the middle: an occluder usually
     * covers part of the window, and the corners are what a frame drag leaves
     * visible. */
    int inset_x = target->width > 2 ? 1 : 0;
    int inset_y = target->height > 2 ? 1 : 0;
    int candidates[5][2] = {
        {target->x + inset_x, target->y + inset_y},
        {target->x + (int)target->width - 1 - inset_x, target->y + inset_y},
        {target->x + inset_x, target->y + (int)target->height - 1 - inset_y},
        {target->x + (int)target->width - 1 - inset_x,
         target->y + (int)target->height - 1 - inset_y},
        {target->x + (int)(target->width / 2), target->y + (int)(target->height / 2)},
    };
    for (size_t index = 0; index < sizeof(candidates) / sizeof(candidates[0]); index++) {
        int x = candidates[index][0];
        int y = candidates[index][1];
        bool hidden = false;
        for (size_t other = 0; other < count; other++) {
            if (rect_contains(&occluders[other], x, y)) {
                hidden = true;
                break;
            }
        }
        if (hidden) {
            continue;
        }
        uint32_t child = host_xwm_child_at(xwm, x, y);
        if (child != 0) {
            return child;
        }
    }
    return 0;
}

uint32_t host_xwm_resolve(struct host_xwm *xwm,
                          const struct host_xwm_rect *occluders, size_t count,
                          const struct host_xwm_rect *target) {
    if (xwm == NULL || xwm->broken || target == NULL || target->width == 0 ||
        target->height == 0) {
        return 0;
    }
    if (xwm->in_request) {
        return 0;
    }
    uint32_t child = probe_target(xwm, occluders, count, target);
    if (child == 0) {
        return 0;
    }
    /* The point may name a window stacked above the one we meant; only a hit
     * whose own geometry is the target rectangle is that window. */
    struct host_xwm_rect geometry;
    memset(&geometry, 0, sizeof(geometry));
    xwm->in_request = true;
    bool ok = query_geometry(xwm, child, &geometry);
    xwm->in_request = false;
    if (!ok || geometry.x != target->x || geometry.y != target->y ||
        geometry.width != target->width || geometry.height != target->height) {
        return 0;
    }
    return child;
}

bool host_xwm_resize(struct host_xwm *xwm, uint32_t window, uint32_t width,
                     uint32_t height) {
    if (xwm == NULL || xwm->broken || window == 0 || width == 0 || height == 0) {
        return false;
    }
    if (xwm->in_request) {
        return false;
    }
    /* CWWidth | CWHeight only: the client's position and border stay put. */
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = OP_CONFIGURE_WINDOW;
    put16(request + 2, 5);
    put32(request + 4, window);
    put16(request + 8, (uint16_t)(CW_WIDTH | CW_HEIGHT));
    put32(request + 12, width);
    put32(request + 16, height);
    if (send_request(xwm, request, sizeof(request)) == 0) {
        return false;
    }
    /* One dispatch commits the configure and the resulting ConfigureNotify. */
    pump_loop(xwm);
    return true;
}

/* Find WM_DELETE_WINDOW in the client's WM_PROTOCOLS list. */
static bool declares_delete_window(struct host_xwm *xwm, uint32_t window) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_PROPERTY;
    request[1] = 0; /* no deletion */
    put16(request + 2, 6);
    put32(request + 4, window);
    put32(request + 8, xwm->wm_protocols);
    put32(request + 12, ATOM_ATOM);
    put32(request + 16, 0);   /* offset */
    put32(request + 20, 64); /* length, in 32-bit units */
    uint16_t sequence = send_request(xwm, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t *reply = calloc(1, REPLY_CAPACITY);
    if (reply == NULL) {
        return false;
    }
    size_t length = 0;
    bool declared = false;
    if (await_reply(xwm, sequence, reply, REPLY_CAPACITY, &length)) {
        uint8_t format = reply[1];
        uint32_t count = get32(reply + 16);
        if (format == 32 && count > 0 && 32u + (size_t)count * 4u <= length) {
            for (uint32_t index = 0; index < count; index++) {
                if (get32(reply + 32u + (size_t)index * 4u) ==
                    xwm->wm_delete_window) {
                    declared = true;
                    break;
                }
            }
        }
    }
    free(reply);
    return declared;
}

enum host_xwm_close host_xwm_request_close(struct host_xwm *xwm,
                                          uint32_t window) {
    if (xwm == NULL || xwm->broken || window == 0) {
        return HOST_XWM_CLOSE_FAILED;
    }
    if (xwm->in_request) {
        return HOST_XWM_CLOSE_FAILED;
    }
    xwm->in_request = true;
    enum host_xwm_close outcome = HOST_XWM_CLOSE_UNDECLARED;
    xwm->last_error = 0;
    if (declares_delete_window(xwm, window)) {
        /* deliver to the window's creator: destination is the window and the
         * mask is empty (C-143), so the library re-encodes the payload with
         * the synthetic bit set (C-144). */
        uint8_t request[44];
        memset(request, 0, sizeof(request));
        request[0] = OP_SEND_EVENT;
        request[1] = 0; /* do not propagate: address the window's owner */
        put16(request + 2, 11);
        put32(request + 4, window);
        put32(request + 8, MATCH_ANY);
        uint8_t *event = request + 12;
        event[0] = EVENT_CLIENT_MESSAGE;
        event[1] = 32; /* format */
        put32(event + 4, window);
        put32(event + 8, xwm->wm_protocols);
        put32(event + 12, xwm->wm_delete_window);
        put32(event + 16, 0); /* CurrentTime */
        if (send_request(xwm, request, sizeof(request)) != 0) {
            outcome = HOST_XWM_CLOSE_ROUTED;
            pump_loop(xwm);
        } else {
            outcome = HOST_XWM_CLOSE_FAILED;
        }
    }
    if (outcome != HOST_XWM_CLOSE_ROUTED && (xwm->broken || xwm->last_error != 0)) {
        outcome = HOST_XWM_CLOSE_FAILED;
    }
    xwm->in_request = false;
    return outcome;
}

/* --------------------------------------------------------------- lifecycle */

struct host_xwm *host_xwm_open(int fd, const uint8_t *cookie, size_t cookie_len,
                               host_xwm_pump_fn pump, void *pump_context) {
    if (fd < 0 || cookie == NULL || cookie_len == 0) {
        return NULL;
    }
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0) {
        return NULL;
    }
    struct host_xwm *xwm = calloc(1, sizeof(*xwm));
    if (xwm == NULL) {
        return NULL;
    }
    xwm->fd = fd;
    xwm->pump = pump;
    xwm->pump_context = pump_context;
    if (!handle_setup(xwm, cookie, cookie_len)) {
        free(xwm);
        return NULL;
    }
    xwm->wm_protocols = intern_atom(xwm, WM_PROTOCOLS_NAME);
    xwm->wm_delete_window = intern_atom(xwm, WM_DELETE_WINDOW_NAME);
    if (xwm->wm_protocols == 0 || xwm->wm_delete_window == 0 ||
        xwm->root == 0 || xwm->broken) {
        free(xwm);
        return NULL;
    }
    xwm->last_error = 0;
    return xwm;
}

void host_xwm_close(struct host_xwm *xwm) {
    if (xwm == NULL) {
        return;
    }
    if (xwm->fd >= 0) {
        close(xwm->fd);
    }
    free(xwm);
}
