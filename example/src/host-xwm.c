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

#define OP_CHANGE_WINDOW_ATTRIBUTES 2
#define OP_GET_WINDOW_ATTRIBUTES 3
#define OP_CONFIGURE_WINDOW 12
#define OP_GET_GEOMETRY 14
#define OP_QUERY_TREE 15
#define OP_CHANGE_PROPERTY 18
#define OP_GET_PROPERTY 20
#define OP_SET_SELECTION_OWNER 22
#define OP_GET_SELECTION_OWNER 23
#define OP_SEND_EVENT 25
#define OP_GET_INPUT_FOCUS 43
#define OP_SET_INPUT_FOCUS 42
#define OP_TRANSLATE_COORDINATES 40

#define MAP_STATE_VIEWABLE 2u
/* The host connection rejects a single reply above its own read limit, so the
 * QueryTree buffer matches that cap and the reply is read in one round trip. */
#define QUERY_TREE_REPLY_CAPACITY 4096u

#define ATOM_ATOM 4u
#define EVENT_CLIENT_MESSAGE 33
#define CW_X 1u
#define CW_Y 2u
#define CW_WIDTH 4u
#define CW_HEIGHT 8u
#define CW_EVENT_MASK 11u
#define CW_EVENT_MASK_BIT (1u << CW_EVENT_MASK)
#define SUBSTRUCTURE_NOTIFY_MASK (1u << 19)
#define SUBSTRUCTURE_REDIRECT_MASK (1u << 20)

#define MATCH_ANY 0u
/* ICCCM 2.0: a client declaring WM_DELETE_WINDOW in WM_PROTOCOLS is entitled
 * to a normal close instead of connection loss. */
#define WM_PROTOCOLS_NAME "WM_PROTOCOLS"
#define WM_DELETE_WINDOW_NAME "WM_DELETE_WINDOW"
#define WM_S0_NAME "WM_S0"
#define COMPOSITE_MANAGER_NAME "_NET_WM_CM_S0"
#define ATOM_TYPE_NAME "ATOM"
#define WINDOW_TYPE_NAME "WINDOW"
#define CARDINAL_TYPE_NAME "CARDINAL"

/* The role XWM owns the seven protected root management properties. */
#define ROOT_PROPERTY_COUNT 7
static const char *const ROOT_PROPERTY_NAMES[ROOT_PROPERTY_COUNT] = {
    "_NET_SUPPORTING_WM_CHECK",
    "_NET_SUPPORTED",
    "_NET_CLIENT_LIST",
    "_NET_CLIENT_LIST_STACKING",
    "_NET_ACTIVE_WINDOW",
    "_NET_CURRENT_DESKTOP",
    "_NET_NUMBER_OF_DESKTOPS",
};

/* Room for a GetProperty reply over a 64-atom request. */
#define REPLY_CAPACITY (32u + 64u * 4u)

struct host_xwm {
    struct host_x11 *x11;
    uint32_t root;
    uint32_t wm_protocols;
    uint32_t wm_delete_window;
    uint32_t wm_s0;
    uint32_t composite_manager;
    uint32_t root_property_count;
    bool owns_root;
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

/* QueryTree (15) on the root: immediate children bottom-to-top, including
 * unmapped and InputOnly windows (C-171), so the caller filters by map state
 * and geometry. */
static bool query_root_children(struct host_xwm *xwm, uint32_t **children,
                                size_t *child_count) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_QUERY_TREE;
    host_x11_put16(request + 2, 2);
    host_x11_put32(request + 4, xwm->root);
    uint16_t sequence = host_x11_send(xwm->x11, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t *reply = calloc(1, QUERY_TREE_REPLY_CAPACITY);
    if (reply == NULL) {
        return false;
    }
    size_t length = 0;
    bool ok = host_x11_await_reply(xwm->x11, sequence, reply,
                                   QUERY_TREE_REPLY_CAPACITY, &length) &&
              length >= 32u && reply[0] == 1;
    size_t count = ok ? (size_t)host_x11_get16(reply + 16) : 0;
    ok = ok && length >= 32u + count * 4u;
    uint32_t *list = NULL;
    if (ok && count > 0) {
        list = calloc(count, sizeof(*list));
        ok = list != NULL;
    }
    if (ok) {
        for (size_t index = 0; index < count; index++) {
            list[index] = host_x11_get32(reply + 32u + index * 4u);
        }
    }
    free(reply);
    if (!ok) {
        free(list);
        return false;
    }
    *children = list;
    *child_count = count;
    return true;
}

static bool geometry_matches(const struct host_xwm_rect *geometry,
                             const struct host_xwm_rect *target) {
    return geometry->x == target->x && geometry->y == target->y &&
           geometry->width == target->width &&
           geometry->height == target->height;
}

static bool rects_intersect(const struct host_xwm_rect *first,
                            const struct host_xwm_rect *second) {
    long long first_right = (long long)first->x + first->width;
    long long first_bottom = (long long)first->y + first->height;
    long long second_right = (long long)second->x + second->width;
    long long second_bottom = (long long)second->y + second->height;
    return first->x < second_right && second->x < first_right &&
           first->y < second_bottom && second->y < first_bottom;
}

static bool rect_contains_rect(const struct host_xwm_rect *outer,
                               const struct host_xwm_rect *inner) {
    long long inner_right = (long long)inner->x + inner->width;
    long long inner_bottom = (long long)inner->y + inner->height;
    long long outer_right = (long long)outer->x + outer->width;
    long long outer_bottom = (long long)outer->y + outer->height;
    return inner->x >= outer->x && inner->y >= outer->y &&
           inner_right <= outer_right && inner_bottom <= outer_bottom;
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
    xwm->in_request = true;
    uint32_t *children = NULL;
    size_t child_count = 0;
    uint32_t resolved = 0;
    bool ok = query_root_children(xwm, &children, &child_count);
    /* Walk the stack top-down so the visible window wins.  A shape can leave
     * no point of the target under a probe, so geometry identifies the window
     * instead of a point hit (C-145, C-167). */
    if (ok) {
        for (size_t index = child_count; index > 0 && resolved == 0; index--) {
            uint32_t child = children[index - 1];
            uint8_t map_state = 0;
            if (!host_xwm_window_map_state(xwm, child, &map_state) ||
                map_state != MAP_STATE_VIEWABLE) {
                continue;
            }
            struct host_xwm_rect geometry;
            memset(&geometry, 0, sizeof(geometry));
            if (!query_geometry(xwm, child, &geometry) ||
                !geometry_matches(&geometry, target)) {
                continue;
            }
            bool blocked = false;
            /* A window stacked above the match is acceptable only when the
             * caller knew about it as an occluder; otherwise the host cannot
             * tell whether the target is actually visible. */
            for (size_t above = index; above < child_count; above++) {
                uint32_t covering = children[above];
                uint8_t covering_state = 0;
                if (!host_xwm_window_map_state(xwm, covering,
                                               &covering_state) ||
                    covering_state != MAP_STATE_VIEWABLE) {
                    continue;
                }
                struct host_xwm_rect covering_geometry;
                memset(&covering_geometry, 0, sizeof(covering_geometry));
                if (!query_geometry(xwm, covering, &covering_geometry) ||
                    !rects_intersect(&covering_geometry, target)) {
                    continue;
                }
                bool known = false;
                for (size_t other = 0; other < count; other++) {
                    if (rect_contains_rect(&occluders[other],
                                           &covering_geometry)) {
                        known = true;
                        break;
                    }
                }
                if (!known) {
                    blocked = true;
                    break;
                }
            }
            if (!blocked) {
                resolved = child;
            }
        }
    }
    free(children);
    xwm->in_request = false;
    return resolved;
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

bool host_xwm_configure(struct host_xwm *xwm, uint32_t window, int x, int y,
                        uint32_t width, uint32_t height) {
    if (!is_usable(xwm) || window == 0 || width == 0 || height == 0 ||
        x < -32768 || x > 32767 || y < -32768 || y > 32767) {
        return false;
    }
    if (xwm->in_request) {
        return false;
    }
    /* Value list order follows the mask: x, y, width, height; every
     * ConfigureWindow value is a 32-bit slot on the wire. */
    uint8_t request[28];
    memset(request, 0, sizeof(request));
    request[0] = OP_CONFIGURE_WINDOW;
    host_x11_put16(request + 2, 7);
    host_x11_put32(request + 4, window);
    host_x11_put16(request + 8, (uint16_t)(CW_X | CW_Y | CW_WIDTH | CW_HEIGHT));
    host_x11_put32(request + 12, (uint32_t)(int32_t)x);
    host_x11_put32(request + 16, (uint32_t)(int32_t)y);
    host_x11_put32(request + 20, width);
    host_x11_put32(request + 24, height);
    if (host_x11_send(xwm->x11, request, sizeof(request)) == 0) {
        return false;
    }
    /* One dispatch commits the configure and its ordered notifications. */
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

static bool send_selection_owner(struct host_x11 *x11, uint32_t owner,
                                 uint32_t selection) {
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = OP_SET_SELECTION_OWNER;
    host_x11_put16(request + 2, 4);
    host_x11_put32(request + 4, owner);
    host_x11_put32(request + 8, selection);
    host_x11_put32(request + 12, 0); /* CurrentTime */
    return host_x11_send(x11, request, sizeof(request)) != 0;
}

static bool query_selection_owner(struct host_x11 *x11, uint32_t selection,
                                  uint32_t *owner) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_SELECTION_OWNER;
    host_x11_put16(request + 2, 2);
    host_x11_put32(request + 4, selection);
    uint16_t sequence = host_x11_send(x11, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t reply[32];
    if (!host_x11_await_reply(x11, sequence, reply, sizeof(reply), NULL)) {
        return false;
    }
    *owner = host_x11_get32(reply + 8);
    return true;
}

static bool send_root_redirect(struct host_x11 *x11, uint32_t root) {
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = OP_CHANGE_WINDOW_ATTRIBUTES;
    host_x11_put16(request + 2, 4);
    host_x11_put32(request + 4, root);
    host_x11_put32(request + 8, CW_EVENT_MASK_BIT);
    host_x11_put32(request + 12,
                   SUBSTRUCTURE_NOTIFY_MASK | SUBSTRUCTURE_REDIRECT_MASK);
    return host_x11_send(x11, request, sizeof(request)) != 0;
}

static bool query_own_event_mask(struct host_x11 *x11, uint32_t window,
                                 uint32_t *mask) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_WINDOW_ATTRIBUTES;
    host_x11_put16(request + 2, 2);
    host_x11_put32(request + 4, window);
    uint16_t sequence = host_x11_send(x11, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t reply[64];
    size_t length = 0;
    if (!host_x11_await_reply(x11, sequence, reply, sizeof(reply), &length) ||
        length < 40u) {
        return false;
    }
    *mask = host_x11_get32(reply + 36);
    return true;
}

static bool send_property32(struct host_x11 *x11, uint32_t window,
                            uint32_t property, uint32_t type,
                            const uint32_t *values, uint32_t count) {
    uint8_t request[64];
    if (count > 8u) {
        return false;
    }
    size_t length = 24u + (size_t)count * 4u;
    memset(request, 0, sizeof(request));
    request[0] = OP_CHANGE_PROPERTY;
    host_x11_put16(request + 2, (uint16_t)(length / 4u));
    host_x11_put32(request + 4, window);
    host_x11_put32(request + 8, property);
    host_x11_put32(request + 12, type);
    request[16] = 32; /* format */
    host_x11_put32(request + 20, count);
    for (uint32_t index = 0; index < count; index++) {
        host_x11_put32(request + 24u + (size_t)index * 4u, values[index]);
    }
    return host_x11_send(x11, request, length) != 0;
}

static bool query_property_equals(struct host_x11 *x11, uint32_t window,
                                  uint32_t property, uint32_t expected_type,
                                  const uint32_t *expected, uint32_t count) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_PROPERTY;
    request[1] = 0; /* no deletion */
    host_x11_put16(request + 2, 6);
    host_x11_put32(request + 4, window);
    host_x11_put32(request + 8, property);
    host_x11_put32(request + 12, 0); /* AnyPropertyType */
    host_x11_put32(request + 16, 0); /* offset */
    host_x11_put32(request + 20, 64); /* long_length in 32-bit units */
    uint16_t sequence = host_x11_send(x11, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t reply[320];
    size_t length = 0;
    if (!host_x11_await_reply(x11, sequence, reply, sizeof(reply), &length) ||
        length < 32u) {
        return false;
    }
    if (reply[1] != 32 || host_x11_get32(reply + 8) != expected_type ||
        host_x11_get32(reply + 12) != 0 ||
        host_x11_get32(reply + 16) != count ||
        length < 32u + (size_t)count * 4u) {
        return false;
    }
    for (uint32_t index = 0; index < count; index++) {
        if (host_x11_get32(reply + 32u + (size_t)index * 4u) !=
            expected[index]) {
            return false;
        }
    }
    return true;
}

/* Take the screen's WM roles and management state on the role connection:
 * one XWM owner per screen, selections, protected root properties and the
 * root redirect selection.  Ownership is checked before takeover and
 * the committed state is read back through this connection's own view. */
static bool claim_root_screen(struct host_xwm *xwm) {
    struct host_x11 *x11 = xwm->x11;
    host_x11_take_error(x11);
    xwm->wm_s0 = host_x11_intern_atom(x11, WM_S0_NAME);
    xwm->composite_manager = host_x11_intern_atom(x11, COMPOSITE_MANAGER_NAME);
    uint32_t atom_type = host_x11_intern_atom(x11, ATOM_TYPE_NAME);
    uint32_t window_type = host_x11_intern_atom(x11, WINDOW_TYPE_NAME);
    uint32_t cardinal_type = host_x11_intern_atom(x11, CARDINAL_TYPE_NAME);
    uint32_t properties[ROOT_PROPERTY_COUNT];
    for (uint32_t index = 0; index < ROOT_PROPERTY_COUNT; index++) {
        properties[index] =
            host_x11_intern_atom(x11, ROOT_PROPERTY_NAMES[index]);
    }
    if (xwm->wm_s0 == 0 || xwm->composite_manager == 0 || atom_type == 0 ||
        window_type == 0 || cardinal_type == 0 || host_x11_is_broken(x11)) {
        return false;
    }
    for (uint32_t index = 0; index < ROOT_PROPERTY_COUNT; index++) {
        if (properties[index] == 0) {
            return false;
        }
    }
    uint32_t owner = 0;
    if (!query_selection_owner(x11, xwm->wm_s0, &owner) || owner != 0 ||
        !query_selection_owner(x11, xwm->composite_manager, &owner) ||
        owner != 0) {
        return false;
    }
    if (!send_selection_owner(x11, xwm->root, xwm->wm_s0) ||
        !send_selection_owner(x11, xwm->root, xwm->composite_manager) ||
        !send_root_redirect(x11, xwm->root)) {
        return false;
    }
    /* No extra client window is created: `_NET_SUPPORTING_WM_CHECK` names the
     * root, which already owns the same property, so a bounded W=2 instance
     * keeps both window slots for the application. */
    uint32_t check_window[1] = {xwm->root};
    uint32_t none[1] = {0};
    uint32_t workspace[1] = {0};
    uint32_t workspace_count[1] = {1};
    bool written =
        send_property32(x11, xwm->root, properties[0], window_type,
                        check_window, 1) &&
        send_property32(x11, xwm->root, properties[1], atom_type, properties,
                        ROOT_PROPERTY_COUNT) &&
        send_property32(x11, xwm->root, properties[2], window_type, NULL, 0) &&
        send_property32(x11, xwm->root, properties[3], window_type, NULL, 0) &&
        send_property32(x11, xwm->root, properties[4], window_type, none, 1) &&
        send_property32(x11, xwm->root, properties[5], cardinal_type,
                        workspace, 1) &&
        send_property32(x11, xwm->root, properties[6], cardinal_type,
                        workspace_count, 1);
    if (!written) {
        return false;
    }
    uint32_t own_mask = 0;
    if (!query_selection_owner(x11, xwm->wm_s0, &owner) ||
        owner != xwm->root ||
        !query_selection_owner(x11, xwm->composite_manager, &owner) ||
        owner != xwm->root ||
        !query_own_event_mask(x11, xwm->root, &own_mask) ||
        (own_mask & (SUBSTRUCTURE_NOTIFY_MASK | SUBSTRUCTURE_REDIRECT_MASK)) !=
            (SUBSTRUCTURE_NOTIFY_MASK | SUBSTRUCTURE_REDIRECT_MASK)) {
        return false;
    }
    bool properties_match =
        query_property_equals(x11, xwm->root, properties[0], window_type,
                              check_window, 1) &&
        query_property_equals(x11, xwm->root, properties[1], atom_type,
                              properties, ROOT_PROPERTY_COUNT) &&
        query_property_equals(x11, xwm->root, properties[2], window_type, NULL,
                              0) &&
        query_property_equals(x11, xwm->root, properties[3], window_type, NULL,
                              0) &&
        query_property_equals(x11, xwm->root, properties[4], window_type, none,
                              1) &&
        query_property_equals(x11, xwm->root, properties[5], cardinal_type,
                              workspace, 1) &&
        query_property_equals(x11, xwm->root, properties[6], cardinal_type,
                              workspace_count, 1);
    if (!properties_match || host_x11_is_broken(x11) ||
        host_x11_take_error(x11) != 0) {
        return false;
    }
    xwm->root_property_count = ROOT_PROPERTY_COUNT;
    xwm->owns_root = true;
    return true;
}

static struct host_xwm *finish_open(struct host_x11 *x11) {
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

struct host_xwm *host_xwm_open(int fd, const uint8_t *cookie, size_t cookie_len,
                               host_xwm_pump_fn pump, void *pump_context) {
    return finish_open(host_x11_open(fd, cookie, cookie_len, pump, pump_context));
}

struct host_xwm *host_xwm_open_role(int fd, host_xwm_pump_fn pump,
                                    void *pump_context) {
    struct host_x11 *x11 = host_x11_open_empty_auth(fd, pump, pump_context);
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
    if (xwm->root == 0 || !claim_root_screen(xwm)) {
        host_x11_close(x11);
        free(xwm);
        return NULL;
    }
    xwm->wm_protocols = host_x11_intern_atom(x11, WM_PROTOCOLS_NAME);
    xwm->wm_delete_window = host_x11_intern_atom(x11, WM_DELETE_WINDOW_NAME);
    if (xwm->wm_protocols == 0 || xwm->wm_delete_window == 0 ||
        host_x11_is_broken(x11)) {
        host_x11_close(x11);
        free(xwm);
        return NULL;
    }
    host_x11_take_error(x11);
    return xwm;
}

bool host_xwm_owns_root(const struct host_xwm *xwm) {
    return xwm != NULL && xwm->owns_root;
}

uint32_t host_xwm_wm_s0(const struct host_xwm *xwm) {
    return xwm != NULL ? xwm->wm_s0 : 0;
}

uint32_t host_xwm_composite_manager(const struct host_xwm *xwm) {
    return xwm != NULL ? xwm->composite_manager : 0;
}

uint32_t host_xwm_root_property_count(const struct host_xwm *xwm) {
    return xwm != NULL ? xwm->root_property_count : 0;
}

bool host_xwm_window_map_state(struct host_xwm *xwm, uint32_t window,
                               uint8_t *map_state) {
    if (!is_usable(xwm) || window == 0 || map_state == NULL) {
        return false;
    }
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_WINDOW_ATTRIBUTES;
    host_x11_put16(request + 2, 2);
    host_x11_put32(request + 4, window);
    uint16_t sequence = host_x11_send(xwm->x11, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t reply[64];
    size_t length = 0;
    if (!host_x11_await_reply(xwm->x11, sequence, reply, sizeof(reply),
                              &length) ||
        length < 44u || reply[0] != 1) {
        return false;
    }
    *map_state = reply[26];
    return true;
}

void host_xwm_close(struct host_xwm *xwm) {
    if (xwm == NULL) {
        return;
    }
    host_x11_close(xwm->x11);
    free(xwm);
}
