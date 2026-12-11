/*
 * Host-side X11 window operations (C-167).
 *
 * See host-xwm.h for the contract.  This file builds the core X11 requests the
 * library already serves; the connection and its request/reply plumbing live in
 * host-x11.c.  It imports no Xlib, XCB, wlroots or Wayland header so the same
 * object file is also driven by the headless CI carrier.
 */
#define _POSIX_C_SOURCE 200809L

#include "host-xwm.h"
#include "host-x11.h"

#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define OP_CONFIGURE_WINDOW 12
#define OP_GET_GEOMETRY 14
#define OP_GET_PROPERTY 20
#define OP_SEND_EVENT 25
#define OP_GET_INPUT_FOCUS 43
#define OP_SET_INPUT_FOCUS 42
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

/* Room for a GetProperty reply over a 64-atom request. */
#define REPLY_CAPACITY (32u + 64u * 4u)

struct host_xwm {
    struct host_x11 *x11;
    uint32_t root;
    uint32_t wm_protocols;
    uint32_t wm_delete_window;
    bool in_request;
};

static bool is_usable(const struct host_xwm *xwm) {
    return xwm != NULL && !host_x11_is_broken(xwm->x11);
}

uint32_t host_xwm_root(const struct host_xwm *xwm) {
    return is_usable(xwm) ? xwm->root : 0;
}

uint32_t host_xwm_child_at(struct host_xwm *xwm, int x, int y) {
    if (!is_usable(xwm) || xwm->root == 0) {
        return 0;
    }
    if (xwm->in_request) {
        return 0;
    }
    xwm->in_request = true;
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = OP_TRANSLATE_COORDINATES;
    host_x11_put16(request + 2, 4);
    host_x11_put32(request + 4, xwm->root); /* src_window: a root point ... */
    host_x11_put32(request + 8, xwm->root); /* ... is expressed against the root */
    host_x11_put16(request + 12, (uint16_t)(int16_t)x);
    host_x11_put16(request + 14, (uint16_t)(int16_t)y);
    uint32_t child = 0;
    uint16_t sequence = host_x11_send(xwm->x11, request, sizeof(request));
    uint8_t reply[64];
    if (sequence != 0 &&
        host_x11_await_reply(xwm->x11, sequence, reply, sizeof(reply), NULL)) {
        child = host_x11_get32(reply + 8);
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
    host_x11_put16(request + 2, 2);
    host_x11_put32(request + 4, window);
    uint16_t sequence = host_x11_send(xwm->x11, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t reply[64];
    if (!host_x11_await_reply(xwm->x11, sequence, reply, sizeof(reply), NULL)) {
        return false;
    }
    /* root, x, y, width, height, border_width after the 8-byte prefix. */
    out->x = (int)(int16_t)host_x11_get16(reply + 12);
    out->y = (int)(int16_t)host_x11_get16(reply + 14);
    out->width = host_x11_get16(reply + 16);
    out->height = host_x11_get16(reply + 18);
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
    if (!is_usable(xwm) || target == NULL || target->width == 0 ||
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
    if (!is_usable(xwm) || window == 0 || width == 0 || height == 0) {
        return false;
    }
    if (xwm->in_request) {
        return false;
    }
    /* CWWidth | CWHeight only: the client's position and border stay put. */
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = OP_CONFIGURE_WINDOW;
    host_x11_put16(request + 2, 5);
    host_x11_put32(request + 4, window);
    host_x11_put16(request + 8, (uint16_t)(CW_WIDTH | CW_HEIGHT));
    host_x11_put32(request + 12, width);
    host_x11_put32(request + 16, height);
    if (host_x11_send(xwm->x11, request, sizeof(request)) == 0) {
        return false;
    }
    /* One dispatch commits the configure and the resulting ConfigureNotify. */
    host_x11_pump(xwm->x11);
    return true;
}

bool host_xwm_set_focus(struct host_xwm *xwm, uint32_t window) {
    if (!is_usable(xwm) || window == 0 || xwm->in_request) {
        return false;
    }
    /* SetInputFocus(window, revert_to=PointerRoot, time=CurrentTime). */
    uint8_t request[12];
    memset(request, 0, sizeof(request));
    request[0] = OP_SET_INPUT_FOCUS;
    request[1] = 1;
    host_x11_put16(request + 2, 3);
    host_x11_put32(request + 4, window);
    host_x11_put32(request + 8, 0);
    if (host_x11_send(xwm->x11, request, sizeof(request)) == 0) {
        return false;
    }
    /* SetInputFocus has no reply; read the committed focus back.  A server
     * rejection arrives as an error before this reply and ends the wait. */
    uint8_t query[4] = {OP_GET_INPUT_FOCUS, 0, 1, 0};
    uint16_t sequence = host_x11_send(xwm->x11, query, sizeof(query));
    if (sequence == 0) {
        return false;
    }
    uint8_t reply[32];
    size_t length = 0;
    if (!host_x11_await_reply(xwm->x11, sequence, reply, sizeof(reply), &length)) {
        /* Drain the reply that the error left behind, keeping the stream in
         * step, then report the rejection. */
        uint8_t drained[32];
        size_t drained_length = 0;
        (void)host_x11_await_reply(xwm->x11, sequence, drained, sizeof(drained),
                                   &drained_length);
        (void)host_x11_take_error(xwm->x11);
        return false;
    }
    if (host_x11_take_error(xwm->x11) != 0) {
        return false;
    }
    if (length < 12 || reply[0] != 1) {
        return false;
    }
    return host_x11_get32(reply + 8) == window;
}
/* Find WM_DELETE_WINDOW in the client's WM_PROTOCOLS list. */
static bool declares_delete_window(struct host_xwm *xwm, uint32_t window) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_PROPERTY;
    request[1] = 0; /* no deletion */
    host_x11_put16(request + 2, 6);
    host_x11_put32(request + 4, window);
    host_x11_put32(request + 8, xwm->wm_protocols);
    host_x11_put32(request + 12, ATOM_ATOM);
    host_x11_put32(request + 16, 0);   /* offset */
    host_x11_put32(request + 20, 64); /* length, in 32-bit units */
    uint16_t sequence = host_x11_send(xwm->x11, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t *reply = calloc(1, REPLY_CAPACITY);
    if (reply == NULL) {
        return false;
    }
    size_t length = 0;
    bool declared = false;
    if (host_x11_await_reply(xwm->x11, sequence, reply, REPLY_CAPACITY, &length)) {
        uint8_t format = reply[1];
        uint32_t count = host_x11_get32(reply + 16);
        if (format == 32 && count > 0 && 32u + (size_t)count * 4u <= length) {
            for (uint32_t index = 0; index < count; index++) {
                if (host_x11_get32(reply + 32u + (size_t)index * 4u) ==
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
    if (!is_usable(xwm) || window == 0) {
        return HOST_XWM_CLOSE_FAILED;
    }
    if (xwm->in_request) {
        return HOST_XWM_CLOSE_FAILED;
    }
    xwm->in_request = true;
    enum host_xwm_close outcome = HOST_XWM_CLOSE_UNDECLARED;
    host_x11_take_error(xwm->x11);
    if (declares_delete_window(xwm, window)) {
        /* deliver to the window's creator: destination is the window and the
         * mask is empty (C-143), so the library re-encodes the payload with
         * the synthetic bit set (C-144). */
        uint8_t request[44];
        memset(request, 0, sizeof(request));
        request[0] = OP_SEND_EVENT;
        request[1] = 0; /* do not propagate: address the window's owner */
        host_x11_put16(request + 2, 11);
        host_x11_put32(request + 4, window);
        host_x11_put32(request + 8, MATCH_ANY);
        uint8_t *event = request + 12;
        event[0] = EVENT_CLIENT_MESSAGE;
        event[1] = 32; /* format */
        host_x11_put32(event + 4, window);
        host_x11_put32(event + 8, xwm->wm_protocols);
        host_x11_put32(event + 12, xwm->wm_delete_window);
        host_x11_put32(event + 16, 0); /* CurrentTime */
        if (host_x11_send(xwm->x11, request, sizeof(request)) != 0) {
            outcome = HOST_XWM_CLOSE_ROUTED;
            host_x11_pump(xwm->x11);
        } else {
            outcome = HOST_XWM_CLOSE_FAILED;
        }
    }
    if (outcome != HOST_XWM_CLOSE_ROUTED &&
        (host_x11_is_broken(xwm->x11) || host_x11_take_error(xwm->x11) != 0)) {
        outcome = HOST_XWM_CLOSE_FAILED;
    }
    xwm->in_request = false;
    return outcome;
}

/* --------------------------------------------------------------- lifecycle */

struct host_xwm *host_xwm_open(int fd, const uint8_t *cookie, size_t cookie_len,
                               host_xwm_pump_fn pump, void *pump_context) {
    struct host_x11 *x11 =
        host_x11_open(fd, cookie, cookie_len, pump, pump_context);
    if (x11 == NULL) {
        return NULL;
    }
    struct host_xwm *xwm = calloc(1, sizeof(*xwm));
    if (xwm == NULL) {
        host_x11_close(x11);
        return NULL;
    }
    xwm->x11 = x11;
    xwm->root = host_x11_root(x11);
    xwm->wm_protocols = host_x11_intern_atom(x11, WM_PROTOCOLS_NAME);
    xwm->wm_delete_window = host_x11_intern_atom(x11, WM_DELETE_WINDOW_NAME);
    if (xwm->wm_protocols == 0 || xwm->wm_delete_window == 0 ||
        xwm->root == 0 || host_x11_is_broken(x11)) {
        host_x11_close(x11);
        free(xwm);
        return NULL;
    }
    host_x11_take_error(x11);
    return xwm;
}

void host_xwm_close(struct host_xwm *xwm) {
    if (xwm == NULL) {
        return;
    }
    host_x11_close(xwm->x11);
    free(xwm);
}
