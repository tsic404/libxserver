/*
 * Host-side X11 window operations (C-167).
 *
 * The compositor owns the display and its seat, so it is also the window
 * manager for the nested X11 session: there is no external X window manager
 * and no EWMH service.  This module is that host's own authenticated X11
 * client.  It never reads XIDs from the library ABI (surface identities stay
 * opaque, C-16); it addresses the visible application window the way any ICCCM
 * client would, by resolving the root child at a root point.
 *
 * Every operation uses only the requests the core profile already serves:
 * TranslateCoordinates, ConfigureWindow, InternAtom, GetProperty and SendEvent.
 */
#ifndef XSV_HOST_XWM_H
#define XSV_HOST_XWM_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct host_xwm;

/* The host drives the library loop itself; a blocking request/reply needs a
 * positive-budget dispatch between poll attempts. */
typedef bool (*host_xwm_pump_fn)(void *context);

/* Outcome of one ICCCM normal-close request (C-167). */
enum host_xwm_close {
    /* WM_DELETE_WINDOW was sent to the window's creator. */
    HOST_XWM_CLOSE_ROUTED = 1,
    /* The client does not declare WM_DELETE_WINDOW; nothing was sent and the
     * client is left running. */
    HOST_XWM_CLOSE_UNDECLARED = 2,
    /* The connection failed; nothing was sent. */
    HOST_XWM_CLOSE_FAILED = 3
};

/* Speak X11 on `fd`, an already connected stream of the instance's own
 * listener (the caller adopted the peer end with xsv_adopt_client).  Takes
 * ownership of `fd` in every case; returns NULL when the setup handshake or
 * an atom request fails. */
struct host_xwm *host_xwm_open(int fd, const uint8_t *cookie, size_t cookie_len,
                               host_xwm_pump_fn pump, void *pump_context);
/* Open the host's role-XWM connection on an XWM-role stream (empty-auth
 * Setup).  On success the connection owns WM_S0, _NET_WM_CM_S0, the XWM
 * protected root properties and root SubstructureRedirect. */
struct host_xwm *host_xwm_open_role(int fd, host_xwm_pump_fn pump,
                                    void *pump_context);
/* Observations of the role screen ownership, for the host trace. */
bool host_xwm_owns_root(const struct host_xwm *xwm);
uint32_t host_xwm_wm_s0(const struct host_xwm *xwm);
uint32_t host_xwm_composite_manager(const struct host_xwm *xwm);
uint32_t host_xwm_root_property_count(const struct host_xwm *xwm);
/* Read the window's current map state through the role connection before a
 * policy decision is committed, so the trace observes server state rather
 * than client-local timing. */
bool host_xwm_window_map_state(struct host_xwm *xwm, uint32_t window,
                               uint8_t *map_state);
void host_xwm_close(struct host_xwm *xwm);

/* A window rectangle in root coordinates: the geometry a surface presents. */
struct host_xwm_rect {
    int x;
    int y;
    uint32_t width;
    uint32_t height;
};

/* XID of the topmost mapped root child containing the root point, or 0 when
 * the point names none.  This is the raw server read; it names whatever is on
 * top at that point, which may be a window covering the one you meant. */
uint32_t host_xwm_child_at(struct host_xwm *xwm, int x, int y);
uint32_t host_xwm_root(const struct host_xwm *xwm);

/* Resolve the root child that presents `target`, or 0 when the host cannot
 * confirm one.
 *
 * `occluders` are the root-space rectangles stacked above the target, so an
 * occluded window still resolves when its cover is known.  The root tree is
 * walked top-down and a viewable child is identified by its GetGeometry
 * equalling the target rectangle, so a window whose shape leaves no point
 * under a probe still resolves; the host never operates on a window it has
 * not identified as the intended one.
 */
uint32_t host_xwm_resolve(struct host_xwm *xwm,
                          const struct host_xwm_rect *occluders, size_t count,
                          const struct host_xwm_rect *target);

/* ConfigureWindow on the interior size; x, y and border stay untouched. */
bool host_xwm_resize(struct host_xwm *xwm, uint32_t window, uint32_t width,
                     uint32_t height);

/* ConfigureWindow on the full geometry, used when the host places a
 * fullscreen window on its current logical output. */
bool host_xwm_configure(struct host_xwm *xwm, uint32_t window, int x, int y,
                        uint32_t width, uint32_t height);

/* Route ICCCM WM_DELETE_WINDOW when the client declares it in WM_PROTOCOLS.
 * Never kills the client. */
enum host_xwm_close host_xwm_request_close(struct host_xwm *xwm, uint32_t window);

/* Set the X input focus to a root child the host has identified.  Revert is
 * PointerRoot, so a destroyed focus window falls back to the window under the
 * pointer instead of leaving the session without a key target. */
bool host_xwm_set_focus(struct host_xwm *xwm, uint32_t window);

#endif /* XSV_HOST_XWM_H */
