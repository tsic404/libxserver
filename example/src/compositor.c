/*
 * xsv-compositor: a small but real Wayland compositor with an in-process
 * libxserver instance.
 *
 * The window-management, scene-graph, seat and cursor scaffolding is adapted
 * from wlroots' tinywl example (wlroots 0.20.2, MIT); see example/UPSTREAM.md
 * for the pinned source and revision.  Everything X11-specific is this
 * repository's own work: the compositor owns a listening Unix socket, adopts
 * connected X11 clients through the public C ABI, presents their frames in the
 * same wlr_scene as native Wayland clients, and routes real seat input into the
 * X11 server only while the seat authority belongs to it.
 *
 * The process also produces the UAT evidence: a JSON-lines trace of surface,
 * seat and routing transitions and on-demand captures of the rendered output
 * (SIGUSR1 writes capture-N.ppm).  SIGUSR2 stops the host-owned XSettings
 * client so its selection clears while the session keeps running.  Captures go
 * through the normal scene render path with the compositor's own pixman output
 * buffer.
 */
#define _GNU_SOURCE
#include "libxserver.h"
#include "host-chrome.h"
#include "host-control.h"
#include "host-display.h"
#include "host-input.h"
#include "host-xwm.h"
#include "host-xsettings.h"

#include <assert.h>
#include <drm_fourcc.h>
#include <errno.h>
#include <fcntl.h>
#include <getopt.h>
#include <math.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#include <wayland-server-core.h>
#include <wayland-server-protocol.h>
#include <wlr/backend.h>
#include <wlr/interfaces/wlr_buffer.h>
#include <wlr/interfaces/wlr_touch.h>
#include <wlr/render/allocator.h>
#include <wlr/render/drm_format_set.h>
#include <wlr/render/swapchain.h>
#include <wlr/render/wlr_renderer.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_cursor.h>
#include <wlr/types/wlr_data_device.h>
#include <wlr/types/wlr_input_device.h>
#include <wlr/types/wlr_keyboard.h>
#include <wlr/types/wlr_output.h>
#include <wlr/types/wlr_output_layout.h>
#include <wlr/types/wlr_pointer.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/types/wlr_seat.h>
#include <wlr/types/wlr_subcompositor.h>
#include <wlr/types/wlr_touch.h>
#include <wlr/types/wlr_virtual_keyboard_v1.h>
#include <wlr/types/wlr_virtual_pointer_v1.h>
#include <wlr/types/wlr_xcursor_manager.h>
#include <wlr/types/wlr_xdg_shell.h>
#include <wlr/util/log.h>
#include <xkbcommon/xkbcommon.h>
#include "xsv-virtual-touch-v1-server-protocol.h"

#define DEFAULT_WIDTH 1024
#define DEFAULT_HEIGHT 600
/* A dispatch step can compose a whole frame: full-window uploads, moves and
 * resizes do.  A large step budget therefore lets one X client's request
 * stream keep the loop here for many seconds while seat, pointer and frame
 * callbacks wait (a GTK4 software-render session starved a motion roundtrip
 * for 48 s).  One step
 * per loop iteration keeps the Wayland side serviced; the library descriptor
 * reports the remaining X work immediately.
 *
 * The host's own synchronous X11 round trips cannot yield to Wayland until the
 * reply arrives, so they drain a bounded batch per pump instead: one step per
 * reply poll would leave the reply behind a legal request backlog and let
 * host-x11's retry allowance expire. */
#define DISPATCH_BUDGET 1
#define BRIDGE_DISPATCH_BUDGET 256
#define SURFACE_KIND_X 1
#define SURFACE_KIND_NATIVE 2
/* Host-drawn window chrome: the resize frame and the close control.  It is
 * not X content, so input on it is served by the host, never injected (C-167). */
#define SURFACE_KIND_X_CHROME 3
#define CHROME_PART_PASSIVE 1
#define CHROME_PART_CLOSE 2
#define CHROME_PART_RESIZE 3
/* Four decorative frame strips plus the close and left-resize controls. */
#define CHROME_TOP 0
#define CHROME_BOTTOM 1
#define CHROME_LEFT 2
#define CHROME_RIGHT 3
#define CHROME_CLOSE 4
#define CHROME_LEFT_RESIZE 5
#define CHROME_COUNT 6
/* Frame thickness in root pixels; the ring and title strip sit outside the
 * client interior so the X window keeps the geometry the client asked for. */
#define CHROME_BORDER 12
#define CHROME_TITLE 28
#define MIN_HOST_WINDOW 64
/* X buttons are wire values 1..255; four 64-bit words cover every one of
 * them, so a press of 1 and a press of 33 are tracked independently. */
#define X_BUTTON_WORDS 4
#define HOST_INPUT_MAX_SOURCES 32
#define HOST_INPUT_MAX_ORPHANED_TOUCHES 32

struct server;
struct xsv_surface;
struct tiny_toplevel;

enum host_input_role {
    HOST_INPUT_ROLE_POINTER,
    HOST_INPUT_ROLE_KEYBOARD,
    HOST_INPUT_ROLE_TOUCH,
};

struct host_input_touch_slot {
    struct wl_list link;
    int32_t wlr_id;
    uint32_t touch_id;
    uint32_t grant_id;
    int32_t x;
    int32_t y;
};

/* One physical or test input device and its current grant generation.  Grant
 * IDs belong to this source: a device that disappears revokes only its own
 * generation, and a re-grant gets a strictly larger ID. */
struct host_input_source {
    struct wl_list link;
    struct server *server;
    enum host_input_role role;
    uint32_t capabilities;
    uint32_t grant_id;
    uint64_t keys_down[4];
    uint64_t keys_held[4];
    uint64_t keys_orphaned[4];
    uint64_t buttons_held[X_BUTTON_WORDS];
    uint64_t buttons_orphaned[X_BUTTON_WORDS];
    struct wl_list touch_slots;
    int32_t orphaned_touch_ids[HOST_INPUT_MAX_ORPHANED_TOUCHES];
    size_t orphaned_touch_count;
};

struct host_pointer_source {
    struct host_input_source source;
    struct wlr_pointer *pointer;
    struct wl_listener destroy;
};

struct host_touch_source {
    struct host_input_source source;
    struct wlr_touch *touch;
    struct wlr_touch embedded_touch;
    bool owns_touch;
    struct wl_resource *resource;
    struct wl_listener destroy;
};

/* Scene nodes carry a tag so input hit-testing can tell X11 subtrees from
 * native ones without guessing from pointers. */
struct node_tag {
    int kind;
    int part; /* CHROME_PART_* for chrome nodes, 0 otherwise */
    void *owner;
};

struct tiny_output {
    struct wl_list link;
    struct server *server;
    struct wlr_output *wlr_output;
    struct wl_listener frame;
    struct wl_listener request_state;
    struct wl_listener destroy;
};

struct tiny_keyboard {
    struct wl_list link;
    struct server *server;
    struct wlr_keyboard *wlr_keyboard;
    struct host_input_source source;
    xkb_layout_index_t last_layout_group;
    struct wl_listener modifiers;
    struct wl_listener key;
    struct wl_listener keymap;
    struct wl_listener destroy;
};

struct tiny_toplevel {
    struct wl_list link;
    struct server *server;
    struct wlr_xdg_toplevel *xdg_toplevel;
    struct wlr_scene_tree *scene_tree;
    struct node_tag tag;
    struct wl_listener map;
    struct wl_listener unmap;
    struct wl_listener commit;
    struct wl_listener destroy;
    struct wl_listener request_move;
    struct wl_listener request_resize;
    struct wl_listener request_maximize;
    struct wl_listener request_fullscreen;
};

/* One mapped root-child X11 surface (C-16).  The frame lease is owned by the
 * wlr_buffer attached to the scene node; when the scene drops it the lease is
 * returned to the library (C-17). */
struct xsv_surface {
    struct wl_list link;
    struct server *server;
    uint64_t id;
    /* Mapping generation: increments on every unmapped -> mapped transition,
     * so a remap of the same protocol id is distinguishable from the mapping
     * that was focused before (C-167). */
    uint64_t generation;
    uint32_t xid;
    struct wlr_scene_tree *tree;
    struct wlr_scene_buffer *node;
    struct node_tag tag;
    int x;
    int y;
    uint32_t width;
    uint32_t height;
    uint32_t stacking;
    bool is_override;
    bool is_fullscreen;
    bool is_mapped;
    struct wl_event_source *pending_timer;
    uint64_t pending_token;
    const uint8_t *pending_pixels;
    uint32_t pending_width;
    uint32_t pending_height;
    uint32_t pending_stride;
    uint32_t pending_format;
    uint64_t pending_mapping_epoch;
    uint32_t pending_output_id;
    uint64_t pending_output_generation;
    /* Host-drawn chrome around the client interior (C-167): four decorative
     * frame strips and the fixed 24x24 close and left-resize controls.  The
     * strips sit outside the interior so the client's own geometry and pixels
     * are untouched; only the two controls take host input. */
    struct wlr_scene_rect *chrome[CHROME_COUNT];
    struct node_tag chrome_tag[CHROME_COUNT];
    bool chrome_visible;
};

/* A delivered frame whose presentation was delayed past the surface lifetime.
 * The pixels stay valid and the token is returned only when the timer fires
 * (C-18, C-21, C-25). */
struct retired_lease {
    struct wl_list link;
    struct server *server;
    uint64_t token;
    struct wl_event_source *timer;
};
/* One delivered v2 WINDOW_REQUEST waiting for queue room after an
 * XSV_V2_LIMIT retry.  Delivery order is retained across retries. */
struct pending_window_decision {
    xsv_window_result_v2 result;
    bool retried;
    uint32_t request_kind;
    uint32_t requested_state;
    uint32_t state_mask;
};

#define HOST_DISPLAY_OUTPUT_LIMIT 16
#define HOST_FULLSCREEN_LIMIT 16
struct host_fullscreen_window {
    uint32_t xid;
    uint64_t window_generation;
    uint32_t output_id;
    uint64_t output_generation;
    int prev_x;
    int prev_y;
    uint32_t prev_width;
    uint32_t prev_height;
    bool active;
};

struct server {
    struct wl_display *wl_display;
    struct wlr_backend *backend;
    struct wlr_renderer *renderer;
    struct wlr_allocator *allocator;
    struct wlr_scene *scene;
    struct wlr_scene_output_layout *scene_layout;
    struct wlr_output_layout *output_layout;

    struct wlr_xdg_shell *xdg_shell;
    struct wl_listener new_xdg_toplevel;
    struct wl_list toplevels;
    struct tiny_toplevel *focused_native;

    struct wlr_cursor *cursor;
    struct wlr_xcursor_manager *cursor_mgr;
    struct wl_listener cursor_motion;
    struct wl_listener cursor_motion_absolute;
    struct wl_listener cursor_button;
    struct wl_listener cursor_axis;
    struct wl_listener cursor_frame;
    struct wl_listener cursor_touch_down;
    struct wl_listener cursor_touch_motion;
    struct wl_listener cursor_touch_up;
    struct wl_listener cursor_touch_cancel;
    struct wl_listener cursor_touch_frame;

    struct wlr_seat *seat;
    struct wl_listener new_input;
    struct wl_listener request_cursor;
    struct wl_listener pointer_focus_change;
    struct wl_list keyboards;

    struct wl_list outputs;
    struct wl_listener new_output;
    struct wl_listener new_virtual_keyboard;
    struct wl_listener new_virtual_pointer;
    bool test_input;
    struct wl_list input_sources;

    /* libxserver embedding */
    xsv_instance *xsv;
    int x_listen_fd;
    char x_socket[108];
    uint8_t cookie[64];
    size_t cookie_len;
    struct wlr_scene_tree *x_tree;
    struct wl_list xsurfaces;
    struct wl_list retired_leases;
    size_t x_surface_count;
    bool seat_active;
    /* XID most recently given X keyboard focus by the host (C-167). */
    uint32_t focused_x_window;
    /* Surface whose top-level XID the host last focused, and the mapping
     * generation that held it. */
    uint64_t focused_x_surface_id;
    uint64_t focused_x_generation;
    /* X-seat buttons whose press was accepted and whose release is pending.
     * Indexed by the full wire button number, so two legal buttons never
     * share a slot. */
    uint64_t x_buttons_held[X_BUTTON_WORDS];
    /* Buttons whose press reached X before the seat retired; their release
     * must not cross to the native scene. */
    uint64_t x_buttons_orphaned[X_BUTTON_WORDS];
    uint32_t consumed_shortcut_keys[16];
    size_t consumed_shortcut_key_count;

    /* Host input state (C-X05-ABI, C-X05-ROUTE, C-X05-XKB). */
    struct host_input_api input_api;
    bool host_input_enabled;
    bool input_locked;
    uint64_t host_input_keymap_revision;
    uint32_t host_input_next_grant_id;
    uint32_t host_input_next_touch_id;
    xsv_host_input_keymap_v2 pending_keymap;
    bool pending_keymap_valid;
    uint32_t host_input_layout_group;
    struct xkb_keymap *host_input_last_keymap;

    /* Host window operations (C-167): the host is its own authenticated X11
     * client, so it never needs an XID from the ABI (C-16). */
    struct host_xwm *xwm;
    /* Host-side XSettings owner (C-166): a second authenticated X11 client
     * carrying the live `_XSETTINGS_S0` selection and its settings window. */
    struct host_xsettings *xsettings;
    /* Host-side resize drag.  It never touches the X seat: the host chrome is
     * not X content, so the client sees only the resulting configure. */
    bool resize_active;
    uint32_t resize_window;
    double resize_start_x;
    double resize_start_y;
    uint32_t resize_start_width;
    uint32_t resize_start_height;

    /* UAT instrumentation */
    FILE *trace;
    char capture_dir[512];
    int capture_seq;
    int presentation_delay_ms;
    int host_pump_delay_ms;
    struct wlr_swapchain *capture_swapchain;
    int capture_width;
    int capture_height;

    /* native window placement policy for this example */
    int native_x;
    int native_y;
    int output_width;
    int output_height;

    /* Host logical-display state for `randr_logical`.  The example operates
     * one primary and one secondary output over the configured nested
     * surface; the library owns the committed topology and projections. */
    bool logical_display;
    int logical_a_width;
    int logical_b_width;
    int logical_height;
    uint64_t display_generation;
    uint64_t display_mapping_epoch;
    uint32_t display_root_width;
    uint32_t display_root_height;
    uint32_t display_root_width_mm;
    uint32_t display_root_height_mm;
    xsv_output_v2 display_outputs[HOST_DISPLAY_OUTPUT_LIMIT];
    uint32_t display_output_count;
    uint32_t display_target_output_id;
    int display_target_x;
    int display_target_y;
    uint32_t display_target_width;
    uint32_t display_target_height;
    bool display_active;
    bool display_reject_next;
    struct host_fullscreen_window fullscreen[HOST_FULLSCREEN_LIMIT];
    size_t fullscreen_count;
    char control_fifo[512];
    struct host_control_fifo control_fifo_state;
    int control_fd;
    struct wl_event_source *control_source;
    char control_buf[1024];
    size_t control_buf_len;

    bool terminating;

    /* ABI entry selection: the default instance is ABI v1; `--profiles`
     * creates an ABI major 2 instance whose event stream and frame leases
     * stay on the v2 calls. */
    bool abi_v2;
    uint64_t enabled_profiles;
    /* ABI v2 instance quotas; the defaults keep earlier carriers identical. */
    uint32_t max_pending_events;
    uint32_t max_windows;
    /* Delivered WINDOW_REQUEST decisions parked after XSV_V2_LIMIT. */
    struct pending_window_decision *pending_decisions;
    size_t pending_decision_count;
    size_t pending_decision_capacity;
    /* Set while a host bridge pump dispatches the library; event draining is
     * deferred until the host round trip completes. */
    bool suppress_event_drain;
    /* UAT stacking policy: raise the X tree above native toplevels when an X
     * surface maps, so a native window can sit behind an X client. */
    bool x11_above_native;
    /* Host-driven interactive move of a native toplevel (xdg_toplevel.move). */
    struct tiny_toplevel *move_toplevel;
    uint32_t move_serial;
    uint32_t move_button;
    /* The native pointer press whose release must reach wlroots, and the
     * toplevel that owns it; used to validate xdg_toplevel.move requests. */
    bool native_press_active;
    struct tiny_toplevel *native_press_toplevel;
    uint32_t native_press_serial;
    uint32_t native_press_button;
    struct wlr_surface *native_press_surface;
    double move_grab_x;
    double move_grab_y;
};

/* ------------------------------------------------------------------ trace */

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000u + (uint64_t)ts.tv_nsec;
}

static uint64_t now_ms(void) {
    return now_ns() / 1000000u;
}

static void trace_json(struct server *server, const char *format, ...) {
    if (server->trace == NULL) {
        return;
    }
    uint64_t ns = now_ns();
    fprintf(server->trace, "{\"t_ms\":%llu,\"t_ns\":%llu,",
            (unsigned long long)(ns / 1000000u), (unsigned long long)ns);
    va_list args;
    va_start(args, format);
    vfprintf(server->trace, format, args);
    va_end(args);
    fprintf(server->trace, "}\n");
    fflush(server->trace);
}

static const char *status_name(xsv_status status) {
    switch (status) {
    case XSV_OK: return "OK";
    case XSV_AGAIN: return "AGAIN";
    case XSV_LIMIT: return "LIMIT";
    case XSV_INVALID: return "INVALID";
    case XSV_BUSY: return "BUSY";
    case XSV_STALE: return "STALE";
    case XSV_NOT_FOUND: return "NOT_FOUND";
    case XSV_FATAL: return "FATAL";
    }
    return "?";
}

static const char *status_name_v2(xsv_status_v2 status) {
    switch (status) {
    case XSV_V2_OK: return "OK";
    case XSV_V2_AGAIN: return "AGAIN";
    case XSV_V2_LIMIT: return "LIMIT";
    case XSV_V2_INVALID: return "INVALID";
    case XSV_V2_STALE: return "STALE";
    case XSV_V2_NOT_FOUND: return "NOT_FOUND";
    }
    return "?";
}

static const char *abi_status_name(const struct server *server, uint32_t status) {
    return server->abi_v2 ? status_name_v2((xsv_status_v2)status)
                          : status_name((xsv_status)status);
}

/* Return one delivered frame lease through the entry of the instance's ABI.
 * A v1 instance uses the v1 call and a v2 instance the v2 call; neither call
 * is legal on the other version (cross-call returns INVALID). */
static uint32_t release_frame(struct server *server, uint64_t token, bool present) {
    if (server->abi_v2) {
        return (uint32_t)xsv_buffer_done_v2(
            server->xsv, token, present ? XSV_BUFFER_PRESENTED : XSV_BUFFER_DROPPED, -1);
    }
    return (uint32_t)xsv_frame_done(server->xsv, token,
                                    present ? XSV_PRESENTED : XSV_DROPPED);
}

static void release_frame_traced(struct server *server, uint64_t token,
                                 bool present, const char *reason) {
    uint32_t status = release_frame(server, token, present);
    char suffix[64] = "";
    if (reason != NULL) {
        snprintf(suffix, sizeof(suffix), ",\"reason\":\"%s\"", reason);
    }
    trace_json(server,
               "\"event\":\"frame_done\",\"token\":%llu,"
               "\"outcome\":\"%s\",\"status\":\"%s\"%s",
               (unsigned long long)token,
               present ? "PRESENTED" : "DROPPED",
               abi_status_name(server, status), suffix);
}

/* -------------------------------------------------------------- xsv buffers */

struct lease_buffer {
    struct wlr_buffer base;
    struct server *server;
    uint64_t token;
    uint64_t mapping_epoch;
    uint32_t output_id;
    uint64_t output_generation;
    const uint8_t *pixels;
    uint8_t *owned;
    size_t stride;
    uint32_t drm_format;
};

static void lease_buffer_destroy(struct wlr_buffer *buffer) {
    struct lease_buffer *lease = wl_container_of(buffer, lease, base);
    if (lease->owned != NULL) {
        free(lease->owned);
    }
    if (lease->token != 0) {
        /* Every reader is gone: hand the immutable pixels back to the library
         * (C-17).  A retired surface reports STALE on this first return
         * (C-18). */
        struct server *server = lease->server;
        bool present = server->display_active;
        const char *reason = NULL;
        if (server->logical_display) {
            present = host_display_frame_presentable(
                server->display_active, server->display_mapping_epoch,
                server->display_outputs, server->display_output_count,
                lease->mapping_epoch, lease->output_id,
                lease->output_generation);
            if (!present) {
                reason = !server->display_active ? "no_active_output"
                                                 : "mapping_changed";
            }
        }
        release_frame_traced(server, lease->token, present, reason);
    }
    wlr_buffer_finish(buffer);
    free(lease);
}

static bool lease_buffer_begin_data_ptr_access(struct wlr_buffer *buffer,
                                               uint32_t flags, void **data,
                                               uint32_t *format, size_t *stride) {
    struct lease_buffer *lease = wl_container_of(buffer, lease, base);
    if ((flags & ~WLR_BUFFER_DATA_PTR_ACCESS_READ) != 0) {
        return false; /* library pixels are immutable for the host (C-17) */
    }
    *data = (void *)lease->pixels;
    *format = lease->drm_format;
    *stride = lease->stride;
    return true;
}

static void lease_buffer_end_data_ptr_access(struct wlr_buffer *buffer) {
    (void)buffer;
}

static const struct wlr_buffer_impl lease_buffer_impl = {
    .destroy = lease_buffer_destroy,
    .begin_data_ptr_access = lease_buffer_begin_data_ptr_access,
    .end_data_ptr_access = lease_buffer_end_data_ptr_access,
};

/* ------------------------------------------------------------------ native */

static struct tiny_toplevel *toplevel_from_tag(struct node_tag *tag) {
    if (tag == NULL || tag->kind != SURFACE_KIND_NATIVE) {
        return NULL;
    }
    return tag->owner;
}

static void focus_native(struct server *server, struct tiny_toplevel *toplevel) {
    server->focused_native = toplevel;
    if (toplevel == NULL) {
        return;
    }
    struct wlr_surface *surface = toplevel->xdg_toplevel->base->surface;
    struct wlr_keyboard *keyboard = wlr_seat_get_keyboard(server->seat);
    if (keyboard != NULL) {
        wlr_seat_keyboard_notify_enter(server->seat, surface,
                                       keyboard->keycodes, keyboard->num_keycodes,
                                       &keyboard->modifiers);
    }
}

static void focus_toplevel(struct tiny_toplevel *toplevel) {
    if (toplevel == NULL) {
        return;
    }
    struct server *server = toplevel->server;
    if (server->seat_active) {
        /* The X11 session currently owns the seat; remember the native target
         * but do not steal keyboard focus from the X session. */
        server->focused_native = toplevel;
        return;
    }
    struct wlr_surface *prev_surface = server->seat->keyboard_state.focused_surface;
    struct wlr_surface *surface = toplevel->xdg_toplevel->base->surface;
    if (prev_surface == surface) {
        return;
    }
    if (prev_surface != NULL) {
        struct wlr_xdg_toplevel *prev = wlr_xdg_toplevel_try_from_wlr_surface(prev_surface);
        if (prev != NULL) {
            wlr_xdg_toplevel_set_activated(prev, false);
        }
    }
    wlr_scene_node_raise_to_top(&toplevel->scene_tree->node);
    wl_list_remove(&toplevel->link);
    wl_list_insert(&server->toplevels, &toplevel->link);
    wlr_xdg_toplevel_set_activated(toplevel->xdg_toplevel, true);
    focus_native(server, toplevel);
}

/* --------------------------------------------------------------- X11 input */

static void xsv_pump(struct server *server);
static bool xsv_pump_budget(struct server *server, uint32_t budget);
static void deactivate_seat(struct server *server);
static bool xwm_role_enabled(const struct server *server);
static void host_fullscreen_forget(struct server *server, uint32_t xid);

static void trace_stack_order(struct server *server) {
    if (server->trace == NULL) {
        return;
    }
    fprintf(server->trace, "{\"t_ms\":%llu,\"event\":\"stack\",\"order\":[",
            (unsigned long long)now_ms());
    for (uint32_t index = 0;; index++) {
        struct xsv_surface *found = NULL;
        for (struct wl_list *item = server->xsurfaces.next;
             item != &server->xsurfaces; item = item->next) {
            struct xsv_surface *surface = wl_container_of(item, surface, link);
            if (surface->is_mapped && surface->stacking == index) {
                found = surface;
                break;
            }
        }
        if (found == NULL) {
            break;
        }
        fprintf(server->trace, "%s%llu", index == 0 ? "" : ",",
                (unsigned long long)found->id);
        if (index > 64) {
            break;
        }
    }
    fprintf(server->trace, "]}\n");
    fflush(server->trace);
}

static void xsv_surface_bring_to_stacking(struct xsv_surface *surface);
static void xsv_surface_release_pending(struct xsv_surface *surface, bool present,
                                        const char *reason);
static struct host_fullscreen_window *host_fullscreen_find(struct server *server,
                                                           uint32_t xid);
static void xsv_surface_chrome_layout(struct server *server,
                                      struct xsv_surface *surface);
static bool host_display_surface_output(struct server *server,
                                        const struct xsv_surface *surface,
                                        uint32_t *output_id,
                                        uint64_t *output_generation) {
    if (server == NULL || !server->logical_display || surface == NULL) {
        return false;
    }
    return host_display_output_for_rect(
        server->display_outputs, server->display_output_count, surface->x,
        surface->y, surface->width, surface->height, output_id,
        output_generation);
}

static bool host_copies_frames(const struct server *server) {
    /* A v2 instance also bounds outstanding FRAME read tickets by
     * max_pending_events.  When that quota cannot cover one ticket per
     * window, holding a zero-copy lease on every surface would starve later
     * frames; copy the immutable pixels and settle the ticket immediately. */
    return server->abi_v2 && server->max_pending_events < server->max_windows;
}

static void xsv_surface_attach_buffer(struct xsv_surface *surface, uint64_t token,
                                      const uint8_t *pixels, uint32_t width,
                                      uint32_t height, uint32_t stride,
                                      uint32_t format, uint64_t mapping_epoch,
                                      uint32_t output_id,
                                      uint64_t output_generation) {
    struct server *server = surface->server;
    if (!server->display_active) {
        release_frame_traced(server, token, false, "no_active_output");
        return;
    }
    if (server->logical_display &&
        !host_display_frame_presentable(
            server->display_active, server->display_mapping_epoch,
            server->display_outputs, server->display_output_count,
            mapping_epoch, output_id, output_generation)) {
        release_frame_traced(server, token, false, "mapping_changed");
        return;
    }
    struct lease_buffer *lease = calloc(1, sizeof(*lease));
    if (lease == NULL) {
        uint32_t status = release_frame(server, token, false);
        trace_json(server,
                   "\"event\":\"frame_done\",\"token\":%llu,"
                   "\"outcome\":\"DROPPED\",\"status\":\"%s\","
                   "\"alloc_failed\":true",
                   (unsigned long long)token,
                   abi_status_name(server, status));
        return;
    }
    const uint8_t *attached_pixels = pixels;
    uint64_t attached_token = token;
    if (host_copies_frames(server)) {
        size_t bytes = (size_t)stride * height;
        uint8_t *owned = malloc(bytes);
        if (owned == NULL) {
            /* A failed copy must not fall back to a long-held zero-copy
             * lease: under a small quota that would occupy the only ticket
             * and starve every later frame. */
            uint32_t status = release_frame(server, token, false);
            trace_json(server,
                       "\"event\":\"frame_done\",\"token\":%llu,"
                       "\"outcome\":\"DROPPED\",\"status\":\"%s\","
                       "\"copy_failed\":true",
                       (unsigned long long)token,
                       abi_status_name(server, status));
            free(lease);
            return;
        }
        memcpy(owned, pixels, bytes);
        attached_pixels = owned;
        lease->owned = owned;
        uint32_t status = release_frame(server, token, true);
        trace_json(server,
                   "\"event\":\"frame_done\",\"token\":%llu,"
                   "\"outcome\":\"PRESENTED\",\"status\":\"%s\",\"copied\":true",
                   (unsigned long long)token,
                   abi_status_name(server, status));
        attached_token = 0;
    }
    lease->server = server;
    lease->token = attached_token;
    lease->mapping_epoch = mapping_epoch;
    lease->output_id = output_id;
    lease->output_generation = output_generation;
    lease->pixels = attached_pixels;
    lease->stride = stride;
    /* Only the ARGB Window Visual frame carries alpha; every other software
     * frame stays opaque BGRX (C-X04-FRAME). */
    lease->drm_format = format == XSV_FORMAT_V2_ARGB8888 ? DRM_FORMAT_ARGB8888
                                                         : DRM_FORMAT_XRGB8888;
    wlr_buffer_init(&lease->base, &lease_buffer_impl, (int)width, (int)height);
    if (surface->node == NULL) {
        surface->node = wlr_scene_buffer_create(surface->tree, &lease->base);
        if (surface->node != NULL) {
            surface->node->node.data = &surface->tag;
            /* Chrome may already exist in this tree from an earlier UPSERT;
             * the interior must stay below it so the controls remain hit. */
            wlr_scene_node_lower_to_bottom(&surface->node->node);
        }
    } else {
        wlr_scene_buffer_set_buffer(surface->node, &lease->base);
    }
    wlr_scene_node_set_enabled(&surface->tree->node, surface->is_mapped);
    /* The scene keeps its own reference; drop ours. */
    wlr_buffer_drop(&lease->base);
    trace_json(server,
               "\"event\":\"frame_attach\",\"surface\":%llu,\"width\":%u,\"height\":%u,"
               "\"format\":%u,\"token\":%llu,\"output_id\":%u",
               (unsigned long long)surface->id, width, height, format,
               (unsigned long long)token, output_id);
}

static void xsv_surface_clear_pending(struct xsv_surface *surface) {
    surface->pending_token = 0;
    surface->pending_pixels = NULL;
    surface->pending_width = 0;
    surface->pending_height = 0;
    surface->pending_stride = 0;
    surface->pending_format = 0;
    surface->pending_mapping_epoch = 0;
    surface->pending_output_id = 0;
    surface->pending_output_generation = 0;
}

static int pending_timer_fire(void *data) {
    struct xsv_surface *surface = data;
    surface->pending_timer = NULL;
    struct server *server = surface->server;
    if (surface->pending_token == 0) {
        return 0;
    }
    if (!surface->is_mapped) {
        /* The surface disappeared while presentation was delayed: finish the
         * reader (ourselves) and return the lease now, without touching the
         * scene (C-18, C-21). */
        trace_json(server,
                   "\"event\":\"delayed_frame_retired\",\"surface\":%llu,\"token\":%llu",
                   (unsigned long long)surface->id,
                   (unsigned long long)surface->pending_token);
        xsv_surface_release_pending(surface, false, "surface_unmapped");
        return 0;
    }
    const char *reason = NULL;
    if (!server->display_active) {
        reason = "no_active_output";
    } else if (server->logical_display &&
               !host_display_frame_presentable(
                   server->display_active, server->display_mapping_epoch,
                   server->display_outputs, server->display_output_count,
                   surface->pending_mapping_epoch, surface->pending_output_id,
                   surface->pending_output_generation)) {
        reason = "mapping_changed";
    }
    if (reason != NULL) {
        trace_json(server,
                   "\"event\":\"delayed_frame_dropped\",\"surface\":%llu,"
                   "\"token\":%llu,\"reason\":\"%s\"",
                   (unsigned long long)surface->id,
                   (unsigned long long)surface->pending_token, reason);
        xsv_surface_release_pending(surface, false, reason);
        return 0;
    }
    uint64_t token = surface->pending_token;
    const uint8_t *pixels = surface->pending_pixels;
    uint32_t width = surface->pending_width;
    uint32_t height = surface->pending_height;
    uint32_t stride = surface->pending_stride;
    uint32_t format = surface->pending_format;
    uint64_t mapping_epoch = surface->pending_mapping_epoch;
    uint32_t output_id = surface->pending_output_id;
    uint64_t output_generation = surface->pending_output_generation;
    xsv_surface_clear_pending(surface);
    xsv_surface_attach_buffer(surface, token, pixels, width, height, stride,
                              format, mapping_epoch, output_id,
                              output_generation);
    return 0;
}

static int pending_timer_fire_retired(void *data) {
    struct retired_lease *retired = data;
    wl_list_remove(&retired->link);
    wl_event_source_remove(retired->timer);
    uint32_t status = release_frame(retired->server, retired->token, false);
    trace_json(retired->server,
               "\"event\":\"frame_done\",\"token\":%llu,\"outcome\":\"DROPPED\","
               "\"status\":\"%s\",\"retired\":true",
               (unsigned long long)retired->token,
               abi_status_name(retired->server, status));
    free(retired);
    return 0;
}

static void xsv_surface_release_pending(struct xsv_surface *surface, bool present,
                                        const char *reason) {
    if (surface->pending_token == 0) {
        return;
    }
    if (surface->pending_timer != NULL) {
        wl_event_source_remove(surface->pending_timer);
        surface->pending_timer = NULL;
    }
    release_frame_traced(surface->server, surface->pending_token, present,
                         reason);
    xsv_surface_clear_pending(surface);
}

static void xsv_surface_present_frame(struct xsv_surface *surface, uint64_t token,
                                      const uint8_t *pixels, uint32_t width,
                                      uint32_t height, uint32_t stride,
                                      uint32_t format) {
    struct server *server = surface->server;
    if (!server->display_active) {
        release_frame_traced(server, token, false, "no_active_output");
        return;
    }
    uint64_t mapping_epoch = server->display_mapping_epoch;
    uint32_t output_id = 0;
    uint64_t output_generation = 0;
    if (server->logical_display) {
        if (!host_display_surface_output(server, surface, &output_id,
                                         &output_generation)) {
            release_frame_traced(server, token, false, "no_active_output");
            return;
        }
        if (!host_display_frame_presentable(
                server->display_active, mapping_epoch, server->display_outputs,
                server->display_output_count, mapping_epoch, output_id,
                output_generation)) {
            release_frame_traced(server, token, false, "mapping_changed");
            return;
        }
    }
    if (server->presentation_delay_ms <= 0) {
        xsv_surface_attach_buffer(surface, token, pixels, width, height,
                                  stride, format, mapping_epoch, output_id,
                                  output_generation);
        return;
    }
    /* Delayed presentation: the lease is held, the pixels stay valid and the
     * compositor keeps running until the timer fires (C-21, C-25). */
    /* A pending frame that is superseded was never presented. */
    xsv_surface_release_pending(surface, false, "superseded");
    surface->pending_token = token;
    surface->pending_pixels = pixels;
    surface->pending_format = format;
    surface->pending_width = width;
    surface->pending_height = height;
    surface->pending_stride = stride;
    surface->pending_mapping_epoch = mapping_epoch;
    surface->pending_output_id = output_id;
    surface->pending_output_generation = output_generation;
    surface->pending_timer = wl_event_loop_add_timer(
        wl_display_get_event_loop(server->wl_display),
        pending_timer_fire, surface);
    wl_event_source_timer_update(surface->pending_timer,
                                 server->presentation_delay_ms);
    trace_json(server,
               "\"event\":\"frame_held\",\"surface\":%llu,\"token\":%llu,"
               "\"width\":%u,\"height\":%u,\"delay_ms\":%d",
               (unsigned long long)surface->id, (unsigned long long)token,
               width, height, server->presentation_delay_ms);
}

static void xsv_surface_bring_to_stacking(struct xsv_surface *surface) {
    /* Reorder the X subtree children in stacking order. */
    for (uint32_t index = 0;; index++) {
        struct xsv_surface *candidate = NULL;
        for (struct wl_list *item = surface->server->xsurfaces.next;
             item != &surface->server->xsurfaces; item = item->next) {
            struct xsv_surface *other = wl_container_of(item, other, link);
            if (other->is_mapped && other->stacking == index) {
                candidate = other;
                break;
            }
        }
        if (candidate == NULL) {
            break;
        }
        wlr_scene_node_raise_to_top(&candidate->tree->node);
        if (index > 64) {
            break;
        }
    }
}

/* ------------------------------------------------------- host window chrome */

static bool xsv_chrome_output_bounds(struct server *server,
                                     const struct xsv_surface *surface,
                                     struct host_chrome_rect *bounds) {
    if (server == NULL || surface == NULL || bounds == NULL ||
        !server->display_active) {
        return false;
    }
    if (!server->logical_display) {
        if (server->output_width <= 0 || server->output_height <= 0) {
            return false;
        }
        bounds->x = 0;
        bounds->y = 0;
        bounds->width = server->output_width;
        bounds->height = server->output_height;
        return true;
    }
    int origin_x = 0;
    int origin_y = 0;
    if (!host_display_active_origin(server->display_outputs,
                                    server->display_output_count, &origin_x,
                                    &origin_y)) {
        return false;
    }
    uint32_t output_id = 0;
    uint64_t generation = 0;
    if (!host_display_output_for_rect(
            server->display_outputs, server->display_output_count, surface->x,
            surface->y, surface->width, surface->height, &output_id,
            &generation)) {
        return false;
    }
    for (uint32_t index = 0; index < server->display_output_count; index++) {
        const xsv_output_v2 *output = &server->display_outputs[index];
        if (output->output_id == output_id && output->generation == generation &&
            host_display_is_active(output)) {
            bounds->x = output->x - origin_x;
            bounds->y = output->y - origin_y;
            bounds->width = (int)output->width;
            bounds->height = (int)output->height;
            return bounds->width > 0 && bounds->height > 0;
        }
    }
    return false;
}

/* The host draws the frame and the two fixed 24x24 controls the user aims at
 * (C-167).  The strips lie strictly outside the client interior rectangle, so
 * the client's own geometry and pixels are never covered by host chrome and a
 * delayed frame still presents as the interior only.  Only the close and
 * left-resize controls take host input; near an output edge their natural
 * rectangles are translated over the visible window so the final hit
 * rectangles stay wholly on the active output. */
static void xsv_surface_chrome_layout(struct server *server,
                                      struct xsv_surface *surface) {
    static const float frame_color[4] = {0.16f, 0.17f, 0.20f, 1.0f};
    static const float close_color[4] = {0.82f, 0.24f, 0.24f, 1.0f};
    if (surface->is_override || surface->is_fullscreen) {
        /* Override-redirect and fullscreen windows have no host frame. */
        surface->chrome_visible = false;
        for (int index = 0; index < CHROME_COUNT; index++) {
            if (surface->chrome[index] != NULL) {
                wlr_scene_node_set_enabled(&surface->chrome[index]->node, false);
            }
        }
        return;
    }
    if (surface->chrome[CHROME_TOP] == NULL) {
        for (int index = 0; index < CHROME_COUNT; index++) {
            surface->chrome[index] = wlr_scene_rect_create(
                surface->tree, 1, 1,
                index == CHROME_CLOSE ? close_color : frame_color);
            if (surface->chrome[index] == NULL) {
                continue;
            }
            surface->chrome_tag[index].kind = SURFACE_KIND_X_CHROME;
            surface->chrome_tag[index].part =
                index == CHROME_CLOSE
                    ? CHROME_PART_CLOSE
                    : (index == CHROME_LEFT_RESIZE ? CHROME_PART_RESIZE
                                                   : CHROME_PART_PASSIVE);
            surface->chrome_tag[index].owner = surface;
            surface->chrome[index]->node.data = &surface->chrome_tag[index];
        }
    }
    for (int index = 0; index < CHROME_COUNT; index++) {
        if (surface->chrome[index] == NULL) {
            return;
        }
    }
    int width = (int)surface->width;
    int height = (int)surface->height;
    struct host_chrome_rect window = {surface->x, surface->y, width, height};
    struct host_chrome_rect output = {0, 0, 0, 0};
    bool have_output = xsv_chrome_output_bounds(server, surface, &output);
    struct host_chrome_placement placement = host_chrome_layout(window, output);
    if (!have_output) {
        placement.visible = false;
    }
    trace_json(server,
               "\"event\":\"chrome_layout\",\"surface\":%llu,\"xid\":%u,"
               "\"window\":[%d,%d,%d,%d],\"output\":[%d,%d,%d,%d],"
               "\"close_natural\":[%d,%d,%d,%d],"
               "\"close\":[%d,%d,%d,%d],"
               "\"left_resize_natural\":[%d,%d,%d,%d],"
               "\"left_resize\":[%d,%d,%d,%d],\"visible\":%s",
               (unsigned long long)surface->id, surface->xid, window.x, window.y,
               window.width, window.height, output.x, output.y, output.width,
               output.height, placement.close_natural.x,
               placement.close_natural.y, placement.close_natural.width,
               placement.close_natural.height, placement.close.x, placement.close.y,
               placement.close.width, placement.close.height,
               placement.left_resize_natural.x, placement.left_resize_natural.y,
               placement.left_resize_natural.width,
               placement.left_resize_natural.height, placement.left_resize.x,
               placement.left_resize.y, placement.left_resize.width,
               placement.left_resize.height,
               placement.visible ? "true" : "false");
    if (!placement.visible) {
        surface->chrome_visible = false;
        for (int index = 0; index < CHROME_COUNT; index++) {
            wlr_scene_node_set_enabled(&surface->chrome[index]->node, false);
        }
        return;
    }
    struct {
        int x, y, width, height;
    } layout[CHROME_COUNT] = {
        [CHROME_TOP] = {-CHROME_BORDER, -CHROME_TITLE,
                        width + 2 * CHROME_BORDER, CHROME_TITLE},
        [CHROME_BOTTOM] = {-CHROME_BORDER, height, width + 2 * CHROME_BORDER,
                           CHROME_BORDER},
        [CHROME_LEFT] = {-CHROME_BORDER, 0, CHROME_BORDER, height},
        [CHROME_RIGHT] = {width, 0, CHROME_BORDER, height},
        [CHROME_CLOSE] = {placement.close.x - surface->x,
                          placement.close.y - surface->y, placement.close.width,
                          placement.close.height},
        [CHROME_LEFT_RESIZE] = {placement.left_resize.x - surface->x,
                                placement.left_resize.y - surface->y,
                                placement.left_resize.width,
                                placement.left_resize.height},
    };
    for (int index = 0; index < CHROME_COUNT; index++) {
        wlr_scene_node_set_enabled(&surface->chrome[index]->node, true);
        wlr_scene_rect_set_size(surface->chrome[index], layout[index].width,
                                layout[index].height);
        wlr_scene_node_set_position(&surface->chrome[index]->node, layout[index].x,
                                    layout[index].y);
    }
    surface->chrome_visible = true;
}

/* Resolve the XID of the window this surface presents.  The host asks its own
 * X11 connection and passes the surfaces stacked above as occluders, so a
 * window covered by a known surface still resolves by geometry; the ABI
 * surface identity stays opaque (C-16). */
static uint32_t surface_window_id(struct server *server,
                                  const struct xsv_surface *surface) {
    if (server->xwm == NULL) {
        return 0;
    }
    struct host_xwm_rect occluders[64];
    size_t count = 0;
    for (struct wl_list *item = server->xsurfaces.next;
         item != &server->xsurfaces &&
         count < sizeof(occluders) / sizeof(occluders[0]);
         item = item->next) {
        struct xsv_surface *other = wl_container_of(item, other, link);
        if (other == surface || !other->is_mapped) {
            continue;
        }
        if (other->stacking <= surface->stacking) {
            continue;
        }
        occluders[count].x = other->x;
        occluders[count].y = other->y;
        occluders[count].width = other->width;
        occluders[count].height = other->height;
        count++;
    }
    struct host_xwm_rect target = {
        .x = surface->x,
        .y = surface->y,
        .width = surface->width,
        .height = surface->height,
    };
    return host_xwm_resolve(server->xwm, occluders, count, &target);
}

/* The host is the nested X session's window manager, so it also places X
 * keyboard focus on the window it activates.  The library keeps the X focus
 * state and its cancellation rules (C-20, C-22); the host only addresses the
 * visible client through its own authenticated connection. */
static struct xsv_surface *xsv_surface_by_id(struct server *server, uint64_t id) {
    for (struct wl_list *item = server->xsurfaces.next; item != &server->xsurfaces;
         item = item->next) {
        struct xsv_surface *surface = wl_container_of(item, surface, link);
        if (surface->id == id) {
            return surface;
        }
    }
    return NULL;
}

static void focus_x_surface(struct server *server, struct xsv_surface *surface) {
    if (surface == NULL || !server->seat_active || !surface->is_mapped ||
        surface->is_override) {
        return;
    }
    /* Snapshot identity before resolving the XID: that host roundtrip
     * dispatches XSV events, so this record may be destroyed or remapped by
     * the time it returns. */
    uint64_t surface_id = surface->id;
    uint64_t generation = surface->generation;
    uint32_t window = surface_window_id(server, surface);
    if (window == 0) {
        return;
    }
    struct xsv_surface *current = xsv_surface_by_id(server, surface_id);
    bool same_mapping = server->seat_active && current != NULL &&
                        current->is_mapped && !current->is_override &&
                        current->generation == generation;
    if (!same_mapping) {
        trace_json(server, "\"event\":\"host_focus\",\"window\":%u,\"status\":\"FAILED\"",
                   window);
        return;
    }
    if (window == server->focused_x_window &&
        surface_id == server->focused_x_surface_id &&
        generation == server->focused_x_generation) {
        return;
    }
    bool accepted = host_xwm_set_focus(server->xwm, window);
    /* The focus roundtrip dispatches too: cache only the same mapping, still
     * mapped and still under an active seat.  A remap must be focused again,
     * and a retired surface never writes the cache back. */
    current = accepted ? xsv_surface_by_id(server, surface_id) : NULL;
    bool established = server->seat_active && current != NULL &&
                       current->is_mapped && !current->is_override &&
                       current->generation == generation;
    if (established) {
        server->focused_x_window = window;
        server->focused_x_surface_id = surface_id;
        server->focused_x_generation = generation;
    }
    trace_json(server, "\"event\":\"host_focus\",\"window\":%u,\"status\":\"%s\"",
               window, established ? "OK" : "FAILED");
}

static void host_resize_trace(struct server *server, uint32_t window, int width,
                              int height, bool ok) {
    trace_json(server,
               "\"event\":\"host_resize\",\"window\":%u,\"width\":%d,\"height\":%d,"
               "\"status\":\"%s\"",
               window, width, height, ok ? "OK" : "FAILED");
}

static void host_close_trace(struct server *server, uint32_t window,
                             enum host_xwm_close result) {
    const char *name = result == HOST_XWM_CLOSE_ROUTED    ? "ROUTED"
                       : result == HOST_XWM_CLOSE_UNDECLARED ? "UNDECLARED"
                                                             : "FAILED";
    trace_json(server, "\"event\":\"host_close\",\"window\":%u,\"result\":\"%s\"",
               window, name);
}

/* Drag the frame to resize the interior.  The pointer delta is applied to the
 * configured size; the client keeps its own position and learns the new size
 * from ConfigureNotify. */
static void host_resize_update(struct server *server, double lx, double ly) {
    int width = (int)server->resize_start_width + (int)(lx - server->resize_start_x);
    int height = (int)server->resize_start_height + (int)(ly - server->resize_start_y);
    if (width < MIN_HOST_WINDOW) {
        width = MIN_HOST_WINDOW;
    }
    if (height < MIN_HOST_WINDOW) {
        height = MIN_HOST_WINDOW;
    }
    bool ok = host_xwm_resize(server->xwm, server->resize_window, (uint32_t)width,
                              (uint32_t)height);
    host_resize_trace(server, server->resize_window, width, height, ok);
    xsv_pump(server);
}

static void host_resize_begin(struct server *server, struct xsv_surface *surface,
                              double lx, double ly) {
    uint32_t window = surface_window_id(server, surface);
    if (window == 0) {
        trace_json(server, "\"event\":\"host_resize\",\"window\":0,\"status\":\"NO_WINDOW\"");
        return;
    }
    server->resize_active = true;
    server->resize_window = window;
    server->resize_start_x = lx;
    server->resize_start_y = ly;
    server->resize_start_width = surface->width;
    server->resize_start_height = surface->height;
    trace_json(server,
               "\"event\":\"host_resize_begin\",\"window\":%u,\"x\":%d,\"y\":%d,"
               "\"width\":%u,\"height\":%u",
               window, (int)lx, (int)ly, surface->width, surface->height);
}

static void host_resize_end(struct server *server) {
    if (!server->resize_active) {
        return;
    }
    server->resize_active = false;
    trace_json(server, "\"event\":\"host_resize_end\",\"window\":%u",
               server->resize_window);
    server->resize_window = 0;
}

/* ICCCM normal close: route WM_DELETE_WINDOW to the client that declared it.
 * The host never kills the process (C-167). */
static void host_close_window(struct server *server, struct xsv_surface *surface) {
    uint32_t window = surface_window_id(server, surface);
    if (window == 0 || server->xwm == NULL) {
        host_close_trace(server, window, HOST_XWM_CLOSE_FAILED);
        return;
    }
    enum host_xwm_close result = host_xwm_request_close(server->xwm, window);
    host_close_trace(server, window, result);
    /* The routed message is an ordinary X event: dispatch it so the client's
     * own exit reaches the loop in this same iteration. */
    xsv_pump(server);
}

static void xsv_surface_upsert(struct server *server, uint64_t id, int x, int y,
                               uint32_t width, uint32_t height, uint32_t stacking,
                               bool is_override, uint64_t event_generation,
                               uint32_t xid) {
    struct xsv_surface *surface = NULL;
    for (struct wl_list *item = server->xsurfaces.next; item != &server->xsurfaces;
         item = item->next) {
        struct xsv_surface *candidate = wl_container_of(item, candidate, link);
        if (candidate->id == id) {
            surface = candidate;
            break;
        }
    }
    if (surface == NULL) {
        surface = calloc(1, sizeof(*surface));
        if (surface == NULL) {
            return;
        }
        surface->server = server;
        surface->id = id;
        surface->tree = wlr_scene_tree_create(server->x_tree);
        surface->tag.kind = SURFACE_KIND_X;
        surface->tag.owner = surface;
        surface->tree->node.data = &surface->tag;
        wl_list_insert(server->xsurfaces.prev, &surface->link);
        server->x_surface_count++;
    }
    surface->x = x;
    surface->y = y;
    surface->width = width;
    surface->height = height;
    surface->stacking = stacking;
    surface->is_override = is_override;
    surface->xid = xid;
    bool was_mapped = surface->is_mapped;
    if (!was_mapped) {
        if (event_generation != 0) {
            surface->generation = event_generation;
        } else {
            surface->generation++;
        }
    }
    surface->is_mapped = true;
    if (server->x11_above_native && !was_mapped) {
        /* The UAT host stacking policy: a mapped X top-level lands above the
         * native background toplevels. */
        wlr_scene_node_raise_to_top(&server->x_tree->node);
    }
    wlr_scene_node_set_enabled(&surface->tree->node, server->display_active);
    wlr_scene_node_set_position(&surface->tree->node, x, y);
    if (surface->node != NULL) {
        wlr_scene_buffer_set_dest_size(surface->node, (int)width, (int)height);
    }
    xsv_surface_chrome_layout(server, surface);
    xsv_surface_bring_to_stacking(surface);
    if (server->abi_v2) {
        trace_json(server,
                   "\"event\":\"upsert\",\"abi\":2,\"surface\":%llu,\"generation\":%llu,"
                   "\"xid\":%u,\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u,"
                   "\"stacking\":%u,\"override\":%s",
                   (unsigned long long)id, (unsigned long long)surface->generation, xid,
                   x, y, width, height, stacking, is_override ? "true" : "false");
    } else {
        trace_json(server,
                   "\"event\":\"upsert\",\"surface\":%llu,\"x\":%d,\"y\":%d,\"width\":%u,"
                   "\"height\":%u,\"stacking\":%u,\"override\":%s",
                   (unsigned long long)id, x, y, width, height, stacking,
                   is_override ? "true" : "false");
    }
    trace_stack_order(server);
}

static void xsv_surface_hide(struct server *server, uint64_t id, uint64_t generation,
                             uint32_t xid) {
    for (struct wl_list *item = server->xsurfaces.next; item != &server->xsurfaces;
         item = item->next) {
        struct xsv_surface *surface = wl_container_of(item, surface, link);
        if (surface->id != id) {
            continue;
        }
        surface->is_mapped = false;
        surface->is_fullscreen = false;
        host_fullscreen_forget(server, surface->xid);
        /* Only the target that actually held the host focus can invalidate it;
         * an unrelated surface leaving must not let a later motion override a
         * client's chosen child focus. */
        if (surface->id == server->focused_x_surface_id) {
            server->focused_x_window = 0;
            server->focused_x_surface_id = 0;
            server->focused_x_generation = 0;
        }
        wlr_scene_node_set_enabled(&surface->tree->node, false);
        if (server->abi_v2) {
            trace_json(server,
                       "\"event\":\"hide\",\"abi\":2,\"surface\":%llu,\"generation\":%llu,"
                       "\"xid\":%u",
                       (unsigned long long)id, (unsigned long long)generation, xid);
        } else {
            trace_json(server, "\"event\":\"hide\",\"surface\":%llu",
                       (unsigned long long)id);
        }
        trace_stack_order(server);
        return;
    }
}

static void xsv_surface_destroy(struct server *server, uint64_t id, uint64_t generation,
                                uint32_t xid) {
    for (struct wl_list *item = server->xsurfaces.next; item != &server->xsurfaces;
         item = item->next) {
        struct xsv_surface *surface = wl_container_of(item, surface, link);
        if (surface->id != id) {
            continue;
        }
        wl_list_remove(&surface->link);
        server->x_surface_count--;
        surface->is_mapped = false;
        surface->is_fullscreen = false;
        host_fullscreen_forget(server, surface->xid);
        if (surface->id == server->focused_x_surface_id) {
            server->focused_x_window = 0;
            server->focused_x_surface_id = 0;
            server->focused_x_generation = 0;
        }
        if (server->abi_v2) {
            trace_json(server,
                       "\"event\":\"destroy\",\"abi\":2,\"surface\":%llu,"
                       "\"generation\":%llu,\"xid\":%u",
                       (unsigned long long)id, (unsigned long long)generation, xid);
        } else {
            trace_json(server, "\"event\":\"destroy\",\"surface\":%llu",
                       (unsigned long long)id);
        }
        /* Destroying the subtree drops the scene's buffer reference, which
         * returns the lease (STALE on the first return after retirement). */
        wlr_scene_node_destroy(&surface->tree->node);
        if (surface->pending_timer != NULL) {
            wl_event_source_remove(surface->pending_timer);
            surface->pending_timer = NULL;
        }
        if (surface->pending_token != 0) {
            /* Delayed presentation: do not return the lease yet.  Retire it
             * and let the reader finish on the same schedule, proving the
             * compositor stays responsive while the token is outstanding. */
            struct retired_lease *retired = calloc(1, sizeof(*retired));
            if (retired != NULL) {
                retired->server = server;
                retired->token = surface->pending_token;
                retired->timer = wl_event_loop_add_timer(
                    wl_display_get_event_loop(server->wl_display),
                    pending_timer_fire_retired, retired);
                wl_list_insert(&server->retired_leases, &retired->link);
                wl_event_source_timer_update(retired->timer,
                                             server->presentation_delay_ms > 0
                                                 ? server->presentation_delay_ms
                                                 : 1);
                trace_json(server,
                           "\"event\":\"lease_retired\",\"surface\":%llu,"
                           "\"token\":%llu",
                           (unsigned long long)id,
                           (unsigned long long)surface->pending_token);
            } else {
                (void)release_frame(server, surface->pending_token, false);
            }
            surface->pending_token = 0;
            surface->pending_pixels = NULL;
        }
        free(surface);
        trace_stack_order(server);
        return;
    }
}

/* -------------------------------------------------------------- xsv pumps */

static bool pending_decision_push(struct server *server,
                                  const xsv_window_result_v2 *result,
                                  bool retried, uint32_t request_kind,
                                  uint32_t requested_state,
                                  uint32_t state_mask) {
    if (server->pending_decision_count == server->pending_decision_capacity) {
        size_t next = server->pending_decision_capacity == 0
                          ? 8
                          : server->pending_decision_capacity * 2;
        struct pending_window_decision *grown =
            realloc(server->pending_decisions, next * sizeof(*grown));
        if (grown == NULL) {
            return false;
        }
        server->pending_decisions = grown;
        server->pending_decision_capacity = next;
    }
    struct pending_window_decision *entry =
        &server->pending_decisions[server->pending_decision_count++];
    entry->result = *result;
    entry->retried = retried;
    entry->request_kind = request_kind;
    entry->requested_state = requested_state;
    entry->state_mask = state_mask;
    return true;
}

static void pending_decision_drop_front(struct server *server) {
    if (server->pending_decision_count == 0) {
        return;
    }
    if (server->pending_decision_count > 1) {
        memmove(&server->pending_decisions[0],
                &server->pending_decisions[1],
                (server->pending_decision_count - 1) *
                    sizeof(server->pending_decisions[0]));
    }
    server->pending_decision_count--;
}

/* ------------------------------------------------ host logical display */

static void host_output_fill(xsv_output_v2 *out, uint32_t output_id,
                             uint32_t flags, uint64_t generation, int32_t x,
                             int32_t y, uint32_t width, uint32_t height) {
    memset(out, 0, sizeof(*out));
    out->size = sizeof(*out);
    out->abi_version = XSV_ABI_VERSION_V2;
    out->output_id = output_id;
    out->flags = flags;
    out->generation = generation;
    out->x = x;
    out->y = y;
    out->width = width;
    out->height = height;
    out->pixel_width = width;
    out->pixel_height = height;
    out->refresh_millihz = 60000;
    out->scale_num = 1;
    out->scale_den = 1;
    out->rotation = 0;
}

static size_t host_format_outputs(char *buffer, size_t size,
                                  const xsv_output_v2 *outputs,
                                  uint32_t count) {
    size_t used = 0;
    buffer[0] = '\0';
    for (uint32_t index = 0; index < count; index++) {
        const xsv_output_v2 *out = &outputs[index];
        int written = snprintf(
            buffer + used, size - used,
            "%s{\"id\":%u,\"flags\":%u,\"generation\":%llu,\"x\":%d,\"y\":%d,"
            "\"width\":%u,\"height\":%u,\"pixel_width\":%u,\"pixel_height\":%u,"
            "\"refresh\":%u,\"scale_num\":%u,\"scale_den\":%u,\"rotation\":%u}",
            index == 0 ? "" : ",", out->output_id, out->flags,
            (unsigned long long)out->generation, out->x, out->y, out->width,
            out->height, out->pixel_width, out->pixel_height,
            out->refresh_millihz, out->scale_num, out->scale_den,
            out->rotation);
        if (written < 0 || (size_t)written >= size - used) {
            break;
        }
        used += (size_t)written;
    }
    return used;
}

static bool host_display_compute_target(const xsv_output_v2 *outputs,
                                        uint32_t count, uint32_t *output_id,
                                        int *x, int *y, uint32_t *width,
                                        uint32_t *height) {
    int32_t min_x = 0;
    int32_t min_y = 0;
    bool have = false;
    for (uint32_t index = 0; index < count; index++) {
        const xsv_output_v2 *out = &outputs[index];
        if ((out->flags & XSV_OUTPUT_ACTIVE) == 0) {
            continue;
        }
        if (!have) {
            min_x = out->x;
            min_y = out->y;
            have = true;
        } else {
            if (out->x < min_x) {
                min_x = out->x;
            }
            if (out->y < min_y) {
                min_y = out->y;
            }
        }
    }
    if (!have) {
        return false;
    }
    const xsv_output_v2 *chosen = NULL;
    for (uint32_t index = 0; index < count; index++) {
        const xsv_output_v2 *out = &outputs[index];
        if ((out->flags & (XSV_OUTPUT_ACTIVE | XSV_OUTPUT_PRIMARY)) ==
            (XSV_OUTPUT_ACTIVE | XSV_OUTPUT_PRIMARY)) {
            chosen = out;
            break;
        }
    }
    if (chosen == NULL) {
        for (uint32_t index = 0; index < count; index++) {
            const xsv_output_v2 *out = &outputs[index];
            if ((out->flags & XSV_OUTPUT_ACTIVE) == 0) {
                continue;
            }
            if (chosen == NULL || out->y < chosen->y ||
                (out->y == chosen->y &&
                 (out->x < chosen->x ||
                  (out->x == chosen->x && out->output_id < chosen->output_id)))) {
                chosen = out;
            }
        }
    }
    if (chosen == NULL) {
        return false;
    }
    *output_id = chosen->output_id;
    *x = (int)(chosen->x - min_x);
    *y = (int)(chosen->y - min_y);
    *width = chosen->width;
    *height = chosen->height;
    return true;
}

static struct host_fullscreen_window *host_fullscreen_find(
    struct server *server, uint32_t xid) {
    for (size_t index = 0; index < server->fullscreen_count; index++) {
        if (server->fullscreen[index].active &&
            server->fullscreen[index].xid == xid) {
            return &server->fullscreen[index];
        }
    }
    return NULL;
}

static void host_fullscreen_forget(struct server *server, uint32_t xid) {
    if (xid == 0) {
        return;
    }
    for (size_t index = 0; index < server->fullscreen_count; index++) {
        if (server->fullscreen[index].xid != xid) {
            continue;
        }
        server->fullscreen[index] =
            server->fullscreen[server->fullscreen_count - 1];
        server->fullscreen_count--;
        return;
    }
}

static void host_fullscreen_set_surface_state(struct server *server,
                                              uint32_t xid, bool fullscreen) {
    for (struct wl_list *item = server->xsurfaces.next;
         item != &server->xsurfaces; item = item->next) {
        struct xsv_surface *surface = wl_container_of(item, surface, link);
        if (surface->xid != xid) {
            continue;
        }
        surface->is_fullscreen = fullscreen;
        xsv_surface_chrome_layout(server, surface);
    }
}

static void host_fullscreen_place(struct server *server,
                                  struct host_fullscreen_window *entry,
                                  const char *reason) {
    if (!entry->active) {
        return;
    }
    struct host_display_choice choice;
    if (!server->display_active || server->xwm == NULL ||
        !host_display_select_output(server->display_outputs,
                                    server->display_output_count,
                                    entry->output_id, entry->output_generation,
                                    &choice)) {
        trace_json(server,
                   "\"event\":\"fullscreen_place\",\"reason\":\"%s\","
                   "\"xid\":%u,\"output_id\":%u,\"status\":\"DEFERRED\"",
                   reason, entry->xid, entry->output_id);
        return;
    }
    bool ok = host_xwm_configure(server->xwm, entry->xid, choice.x, choice.y,
                                 choice.width, choice.height);
    entry->output_id = choice.output_id;
    entry->output_generation = choice.output_generation;
    trace_json(server,
               "\"event\":\"fullscreen_place\",\"reason\":\"%s\","
               "\"xid\":%u,\"output_id\":%u,\"x\":%d,\"y\":%d,"
               "\"width\":%u,\"height\":%u,\"status\":\"%s\"",
               reason, entry->xid, entry->output_id, choice.x, choice.y,
               choice.width, choice.height, ok ? "OK" : "FAILED");
}

static void host_fullscreen_apply_action(
    struct server *server, uint32_t xid, uint32_t request_kind,
    uint32_t requested_state, uint32_t state_mask, int32_t x, int32_t y,
    uint32_t width, uint32_t height) {
    if (!server->logical_display ||
        request_kind != XSV_REQUEST_EWMH_STATE ||
        (state_mask & XSV_STATE_FULLSCREEN) == 0 || xid == 0) {
        return;
    }
    struct host_fullscreen_window *entry = host_fullscreen_find(server, xid);
    bool currently = entry != NULL;
    bool desired = currently;
    if (requested_state == 0) {
        desired = false;
    } else if (requested_state == 1) {
        desired = true;
    } else if (requested_state == 2) {
        desired = !currently;
    } else {
        return;
    }
    if (desired) {
        if (entry == NULL) {
            if (server->fullscreen_count >= HOST_FULLSCREEN_LIMIT) {
                trace_json(server,
                           "\"event\":\"fullscreen_policy\",\"xid\":%u,"
                           "\"desired\":true,\"status\":\"LIMIT\"",
                           xid);
                return;
            }
            entry = &server->fullscreen[server->fullscreen_count++];
            memset(entry, 0, sizeof(*entry));
            entry->xid = xid;
            entry->prev_x = x;
            entry->prev_y = y;
            entry->prev_width = width > 0 ? width : 1;
            entry->prev_height = height > 0 ? height : 1;
            entry->active = true;
        }
        host_fullscreen_set_surface_state(server, xid, true);
        host_fullscreen_place(server, entry, "fullscreen_request");
        trace_json(server,
                   "\"event\":\"fullscreen_policy\",\"xid\":%u,"
                   "\"action\":%u,\"desired\":true,\"output_id\":%u,"
                   "\"status\":\"OK\"",
                   xid, requested_state, entry->output_id);
        return;
    }
    host_fullscreen_set_surface_state(server, xid, false);
    if (entry != NULL) {
        int prev_x = entry->prev_x;
        int prev_y = entry->prev_y;
        uint32_t prev_width = entry->prev_width;
        uint32_t prev_height = entry->prev_height;
        host_fullscreen_forget(server, xid);
        if (server->display_active && server->xwm != NULL &&
            prev_width > 0 && prev_height > 0) {
            bool ok = host_xwm_configure(server->xwm, xid, prev_x, prev_y,
                                         prev_width, prev_height);
            trace_json(server,
                       "\"event\":\"fullscreen_place\",\"reason\":\"exit\","
                       "\"xid\":%u,\"x\":%d,\"y\":%d,\"width\":%u,"
                       "\"height\":%u,\"status\":\"%s\"",
                       xid, prev_x, prev_y, prev_width, prev_height,
                       ok ? "OK" : "FAILED");
        }
    }
    trace_json(server,
               "\"event\":\"fullscreen_policy\",\"xid\":%u,"
               "\"action\":%u,\"desired\":false,\"status\":\"OK\"",
               xid, requested_state);
}

static void host_display_apply_topology(struct server *server,
                                        uint64_t generation,
                                        const uint32_t root[4],
                                        const xsv_output_v2 *outputs,
                                        uint32_t count) {
    uint32_t copy_count = count < HOST_DISPLAY_OUTPUT_LIMIT
                              ? count
                              : HOST_DISPLAY_OUTPUT_LIMIT;
    if (outputs == NULL) {
        copy_count = 0;
    }
    xsv_output_v2 previous[HOST_DISPLAY_OUTPUT_LIMIT];
    uint32_t previous_count = server->display_output_count;
    if (previous_count > 0) {
        memcpy(previous, server->display_outputs,
               previous_count * sizeof(previous[0]));
    }
    xsv_output_v2 next[HOST_DISPLAY_OUTPUT_LIMIT];
    if (copy_count > 0) {
        memcpy(next, outputs, copy_count * sizeof(next[0]));
    }
    bool mapping_changed = false;
    if (server->logical_display) {
        mapping_changed = host_display_mapping_changed(
            previous_count > 0 ? previous : NULL, previous_count,
            copy_count > 0 ? next : NULL, copy_count);
        if (mapping_changed) {
            server->display_mapping_epoch++;
        }
    }
    server->display_generation = generation;
    server->display_root_width = root[0];
    server->display_root_height = root[1];
    server->display_root_width_mm = root[2];
    server->display_root_height_mm = root[3];
    server->display_output_count = copy_count;
    if (copy_count > 0) {
        memcpy(server->display_outputs, next,
               copy_count * sizeof(xsv_output_v2));
    }
    uint32_t target_id = 0;
    int target_x = 0;
    int target_y = 0;
    uint32_t target_width = 0;
    uint32_t target_height = 0;
    bool active = host_display_compute_target(
        server->display_outputs, copy_count, &target_id, &target_x, &target_y,
        &target_width, &target_height);
    server->display_active = active;
    server->display_target_output_id = target_id;
    server->display_target_x = target_x;
    server->display_target_y = target_y;
    server->display_target_width = target_width;
    server->display_target_height = target_height;

    char formatted[2048];
    host_format_outputs(formatted, sizeof(formatted), server->display_outputs,
                        copy_count);
    trace_json(server,
               "\"event\":\"topology_changed\",\"abi\":2,"
               "\"topology_generation\":%llu,"
               "\"root\":[%u,%u,%u,%u],\"output_count\":%u,\"outputs\":[%s],"
               "\"active\":%s,\"target_output_id\":%u,"
               "\"target\":[%d,%d,%u,%u]",
               (unsigned long long)generation, root[0], root[1], root[2],
               root[3], copy_count, formatted, active ? "true" : "false",
               target_id, target_x, target_y, target_width, target_height);

    if (!active) {
        for (struct wl_list *item = server->xsurfaces.next;
             item != &server->xsurfaces; item = item->next) {
            struct xsv_surface *surface = wl_container_of(item, surface, link);
            xsv_surface_release_pending(surface, false, "no_active_output");
            if (surface->node != NULL) {
                wlr_scene_buffer_set_buffer(surface->node, NULL);
            }
            wlr_scene_node_set_enabled(&surface->tree->node, false);
        }
        for (size_t index = 0; index < X_BUTTON_WORDS; index++) {
            server->x_buttons_orphaned[index] |= server->x_buttons_held[index];
            server->x_buttons_held[index] = 0;
        }
        return;
    }
    for (struct wl_list *item = server->xsurfaces.next;
         item != &server->xsurfaces; item = item->next) {
        struct xsv_surface *surface = wl_container_of(item, surface, link);
        if (mapping_changed) {
            xsv_surface_release_pending(surface, false, "mapping_changed");
            if (surface->node != NULL) {
                wlr_scene_buffer_set_buffer(surface->node, NULL);
            }
        }
        if (surface->is_mapped) {
            wlr_scene_node_set_enabled(&surface->tree->node, true);
            xsv_surface_chrome_layout(server, surface);
        }
    }
    if (mapping_changed) {
        for (size_t index = 0; index < server->fullscreen_count; index++) {
            host_fullscreen_place(server, &server->fullscreen[index],
                                  "topology");
        }
    }
}

static void trace_window_decision(struct server *server,
                                  const xsv_window_result_v2 *result,
                                  xsv_status_v2 status, bool retried) {
    trace_json(server,
               "\"event\":\"window_decision\",\"abi\":2,\"request_id\":%llu,"
               "\"instance_generation\":%llu,\"window_generation\":%llu,"
               "\"xid\":%u,\"decision\":\"%s\",\"status\":\"%s\","
               "\"retried\":%s,\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u",
               (unsigned long long)result->request_id,
               (unsigned long long)result->instance_generation,
               (unsigned long long)result->window_generation,
               result->xid,
               result->decision == XSV_DECISION_ACCEPT ? "ACCEPT" : "REJECT",
               status_name_v2(status), retried ? "true" : "false", result->x,
               result->y, result->width, result->height);
}

static void trace_window_pre_state(struct server *server,
                                  const xsv_window_result_v2 *result,
                                  bool retried) {
    if (server->xwm == NULL || !xwm_role_enabled(server)) {
        return;
    }
    uint8_t map_state = 0xffu;
    bool queried = host_xwm_window_map_state(server->xwm, result->xid,
                                             &map_state);
    trace_json(server,
               "\"event\":\"window_pre_state\",\"abi\":2,"
               "\"source\":\"xwm_role_get_window_attributes\","
               "\"retried\":%s,\"request_id\":%llu,\"instance_generation\":%llu,"
               "\"window_generation\":%llu,\"xid\":%u,\"map_state\":%u,"
               "\"status\":\"%s\"",
               retried ? "true" : "false",
               (unsigned long long)result->request_id,
               (unsigned long long)result->instance_generation,
               (unsigned long long)result->window_generation, result->xid,
               (unsigned)map_state, queried ? "OK" : "FAILED");
}

/* Accept the requested geometry/state; the host does not take focus here.
 * A LIMIT attempt parks the decision with its original request ID so the
 * pump can drain queued events and retry the same record (C-V2-WINDOW-REQUEST). */
static void xsv_handle_window_request_v2(struct server *server,
                                         const xsv_event_v2 *event) {
    const xsv_window_request_v2 *request = &event->payload.window_request;
    /* Snapshot the borrowed payload before any host round trip or ABI call
     * can invalidate the event memory. */
    uint32_t request_kind = request->request_kind;
    uint32_t requested_state = request->requested_state;
    uint32_t state_mask = request->state_mask;
    uint32_t xid = request->xid;
    int32_t request_x = request->x;
    int32_t request_y = request->y;
    uint32_t request_width = request->width;
    uint32_t request_height = request->height;
    trace_json(server,
               "\"event\":\"window_request\",\"abi\":2,\"sequence\":%llu,"
               "\"request_kind\":%u,\"requested_state\":%u,\"state_mask\":%u,"
               "\"request_id\":%llu,\"instance_generation\":%llu,"
               "\"window_generation\":%llu,\"expected_state_version\":%llu,"
               "\"xid\":%u,\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u",
               (unsigned long long)event->sequence, request_kind,
               requested_state, state_mask,
               (unsigned long long)request->request_id,
               (unsigned long long)request->instance_generation,
               (unsigned long long)request->window_generation,
               (unsigned long long)request->expected_state_version, xid,
               request_x, request_y, request_width, request_height);
    xsv_window_result_v2 result;
    memset(&result, 0, sizeof(result));
    result.size = sizeof(result);
    result.abi_version = XSV_ABI_VERSION_V2;
    result.decision = XSV_DECISION_ACCEPT;
    result.instance_generation = request->instance_generation;
    result.request_id = request->request_id;
    result.window_generation = request->window_generation;
    result.xid = xid;
    result.x = request_x;
    result.y = request_y;
    result.width = request_width;
    result.height = request_height;
    if (server->pending_decision_count > 0) {
        /* Keep the delivered request order behind the parked decision. */
        if (!pending_decision_push(server, &result, false, request_kind,
                                   requested_state, state_mask)) {
            trace_json(server,
                       "\"event\":\"window_decision_drop\",\"reason\":\"OOM\","
                       "\"request_id\":%llu",
                       (unsigned long long)result.request_id);
        }
        return;
    }
    trace_window_pre_state(server, &result, false);
    xsv_status_v2 status = xsv_resolve_window_v2(server->xsv, &result);
    trace_window_decision(server, &result, status, false);
    if (status == XSV_V2_OK && result.decision == XSV_DECISION_ACCEPT) {
        host_fullscreen_apply_action(server, xid, request_kind,
                                     requested_state, state_mask, request_x,
                                     request_y, request_width, request_height);
    }
    if (status == XSV_V2_LIMIT) {
        if (!pending_decision_push(server, &result, true, request_kind,
                                   requested_state, state_mask)) {
            trace_json(server,
                       "\"event\":\"window_decision_drop\",\"reason\":\"OOM\","
                       "\"request_id\":%llu",
                       (unsigned long long)result.request_id);
        }
    }
}

/* Retry the oldest parked decision after the event queue was drained. */
static xsv_status_v2 retry_pending_decision_v2(struct server *server) {
    struct pending_window_decision entry = server->pending_decisions[0];
    xsv_status_v2 status = xsv_resolve_window_v2(server->xsv, &entry.result);
    trace_window_decision(server, &entry.result, status, entry.retried);
    if (status == XSV_V2_LIMIT) {
        /* The queue was drained after the state readback, so a remaining LIMIT
         * is the instance's non-transient pixel-budget refusal.  Settle this
         * request identity explicitly as a rejection so later decisions are
         * not blocked. */
        xsv_window_result_v2 rejected = entry.result;
        rejected.decision = XSV_DECISION_REJECT;
        xsv_status_v2 settled = xsv_resolve_window_v2(server->xsv, &rejected);
        trace_window_decision(server, &rejected, settled, true);
        pending_decision_drop_front(server);
        return settled;
    }
    pending_decision_drop_front(server);
    if (status == XSV_V2_OK && entry.result.decision == XSV_DECISION_ACCEPT) {
        host_fullscreen_apply_action(
            server, entry.result.xid, entry.request_kind,
            entry.requested_state, entry.state_mask, entry.result.x,
            entry.result.y, entry.result.width, entry.result.height);
    }
    return status;
}

static void xsv_handle_display_config_request(struct server *server,
                                              const xsv_event_v2 *event) {
    const xsv_display_config_request_v2 *request =
        &event->payload.display_config_request;
    uint64_t request_id = request->request_id;
    uint64_t expected = request->expected_topology_generation;
    uint32_t request_kind = request->request_kind;
    uint32_t count = request->output_count;
    uint64_t deadline = request->deadline_monotonic_ns;
    uint32_t root[4] = {request->root_width, request->root_height,
                        request->root_width_mm, request->root_height_mm};
    xsv_output_v2 *outputs = NULL;
    if (count > 0) {
        outputs = calloc(count, sizeof(*outputs));
        if (outputs != NULL && request->outputs != NULL) {
            memcpy(outputs, request->outputs, count * sizeof(*outputs));
        }
    }
    char formatted[2048];
    if (outputs != NULL) {
        host_format_outputs(formatted, sizeof(formatted), outputs, count);
    } else {
        formatted[0] = '\0';
    }
    trace_json(server,
               "\"event\":\"display_config_request\",\"abi\":2,"
               "\"sequence\":%llu,\"request_id\":%llu,"
               "\"request_kind\":%u,\"expected_topology_generation\":%llu,"
               "\"deadline_monotonic_ns\":%llu,\"root\":[%u,%u,%u,%u],"
               "\"output_count\":%u,\"outputs\":[%s]",
               (unsigned long long)event->sequence,
               (unsigned long long)request_id, request_kind,
               (unsigned long long)expected, (unsigned long long)deadline,
               root[0], root[1], root[2], root[3], count, formatted);
    bool reject = server->display_reject_next;
    if (reject) {
        server->display_reject_next = false;
    }
    if (!reject && count > 0 && outputs == NULL) {
        reject = true;
    }
    xsv_display_config_v2 decision;
    memset(&decision, 0, sizeof(decision));
    decision.size = sizeof(decision);
    decision.abi_version = XSV_ABI_VERSION_V2;
    decision.request_id = request_id;
    decision.expected_topology_generation = expected;
    if (reject) {
        decision.decision = XSV_DECISION_REJECT;
        decision.new_topology_generation = 0;
        decision.output_count = 0;
        decision.outputs = NULL;
    } else {
        decision.decision = XSV_DECISION_ACCEPT;
        decision.new_topology_generation = expected + 1;
        decision.output_count = count;
        decision.outputs = count > 0 ? outputs : NULL;
    }
    xsv_status_v2 status =
        xsv_resolve_display_config_v2(server->xsv, &decision);
    trace_json(server,
               "\"event\":\"display_config_decision\",\"abi\":2,"
               "\"request_id\":%llu,\"expected_topology_generation\":%llu,"
               "\"decision\":\"%s\",\"new_topology_generation\":%llu,"
               "\"output_count\":%u,\"status\":\"%s\"",
               (unsigned long long)request_id,
               (unsigned long long)expected,
               reject ? "REJECT" : "ACCEPT",
               (unsigned long long)decision.new_topology_generation,
               decision.output_count,
               status_name_v2(status));
    free(outputs);
}

static void xsv_handle_topology_changed(struct server *server,
                                        const xsv_event_v2 *event) {
    const xsv_topology_v2 *topology = &event->payload.topology;
    uint32_t root[4] = {topology->root_width, topology->root_height,
                        topology->root_width_mm, topology->root_height_mm};
    uint32_t copy_count = topology->output_count < HOST_DISPLAY_OUTPUT_LIMIT
                              ? topology->output_count
                              : HOST_DISPLAY_OUTPUT_LIMIT;
    xsv_output_v2 copied[HOST_DISPLAY_OUTPUT_LIMIT];
    if (copy_count > 0 && topology->outputs != NULL) {
        memcpy(copied, topology->outputs, copy_count * sizeof(*copied));
    } else {
        copy_count = 0;
    }
    host_display_apply_topology(server, topology->topology_generation, root,
                                copied, copy_count);
}

static bool xsv_process_queued_events_v2(struct server *server) {
    for (;;) {
        xsv_event_v2 event;
        memset(&event, 0, sizeof(event));
        event.size = sizeof(event);
        event.abi_version = XSV_ABI_VERSION_V2;
        xsv_status_v2 status = xsv_next_event_v2(server->xsv, &event);
        if (status == XSV_V2_AGAIN) {
            return true;
        }
        if (status != XSV_V2_OK) {
            trace_json(server, "\"event\":\"xsv_event_error\",\"status\":\"%s\"",
                       status_name_v2(status));
            return false;
        }
        switch (event.tag) {
        case XSV_EVENT_V2_WINDOW_REQUEST:
            xsv_handle_window_request_v2(server, &event);
            break;
        case XSV_EVENT_V2_DISPLAY_CONFIG_REQUEST:
            xsv_handle_display_config_request(server, &event);
            break;
        case XSV_EVENT_V2_TOPOLOGY_CHANGED:
            xsv_handle_topology_changed(server, &event);
            break;
        case XSV_EVENT_V2_SURFACE_UPSERT: {
            const xsv_surface_upsert_v2 *upsert =
                &event.payload.surface_upsert;
            xsv_surface_upsert(
                server, event.object_id, upsert->x, upsert->y, upsert->width,
                upsert->height, upsert->stacking,
                (upsert->flags & XSV_SURFACE_OVERRIDE_REDIRECT) != 0,
                event.object_generation, event.xid);
            break;
        }
        case XSV_EVENT_V2_SURFACE_HIDE:
            xsv_surface_hide(server, event.object_id, event.object_generation,
                             event.xid);
            break;
        case XSV_EVENT_V2_SURFACE_DESTROY:
            xsv_surface_destroy(server, event.object_id,
                                event.object_generation, event.xid);
            break;
        case XSV_EVENT_V2_FRAME: {
            const xsv_frame_descriptor_v2 *frame = &event.payload.frame;
            struct xsv_surface *surface =
                xsv_surface_by_id(server, event.object_id);
            /* The damage array is only borrowed until the next ABI call, so
             * it is copied into the trace before the frame is presented. */
            char damage[512];
            size_t used = 0;
            damage[0] = '\0';
            for (uint32_t index = 0;
                 index < frame->damage_count && used + 40 < sizeof(damage);
                 index++) {
                const xsv_damage_rect_v2 *rect = &frame->damage[index];
                int written = snprintf(
                    damage + used, sizeof(damage) - used, "%s[%u,%u,%u,%u]",
                    index == 0 ? "" : ",", rect->x, rect->y, rect->width,
                    rect->height);
                if (written < 0) {
                    break;
                }
                used += (size_t)written;
            }
            trace_json(server,
                       "\"event\":\"frame_v2\",\"surface\":%llu,"
                       "\"generation\":%llu,\"xid\":%u,"
                       "\"frame_sequence\":%llu,\"format\":%u,\"width\":%u,"
                       "\"height\":%u,\"stride\":%u,\"byte_len\":%llu,"
                       "\"damage_count\":%u,\"damage\":[%s],\"x\":%d,"
                       "\"y\":%d,\"token\":%llu",
                       (unsigned long long)event.object_id,
                       (unsigned long long)event.object_generation,
                       event.xid,
                       (unsigned long long)event.frame_sequence,
                       frame->format, frame->width, frame->height,
                       frame->stride_bytes,
                       (unsigned long long)frame->byte_len,
                       frame->damage_count, damage,
                       surface != NULL ? surface->x : 0,
                       surface != NULL ? surface->y : 0,
                       (unsigned long long)frame->token);
            if (surface == NULL) {
                (void)release_frame(server, frame->token, false);
                break;
            }
            xsv_surface_present_frame(
                surface, frame->token, frame->pixels, frame->width,
                frame->height, frame->stride_bytes, frame->format);
            break;
        }
        case XSV_EVENT_V2_BUFFER:
            /* Only a GPU profile produces BUFFER; this host selects none,
             * so a BUFFER is a host/protocol error rather than a
             * presentable frame. */
            for (uint32_t index = 0; index < event.fd_count; index++) {
                close(event.fds[index]);
            }
            trace_json(server,
                       "\"event\":\"xsv_event_error\","
                       "\"status\":\"UNEXPECTED_BUFFER\",\"tag\":%u",
                       event.tag);
            break;
        default:
            trace_json(server,
                       "\"event\":\"xsv_event_error\","
                       "\"status\":\"UNEXPECTED_TAG\",\"tag\":%u",
                       event.tag);
            break;
        }
    }
}

static void xsv_drain_events_v2(struct server *server) {
    bool head_prepared = false;
    for (;;) {
        if (!xsv_process_queued_events_v2(server)) {
            return;
        }
        if (server->pending_decision_count == 0) {
            return;
        }
        if (!head_prepared) {
            struct pending_window_decision *entry =
                &server->pending_decisions[0];
            trace_json(server,
                       "\"event\":\"window_drain_boundary\",\"abi\":2,"
                       "\"pending\":%zu",
                       server->pending_decision_count);
            if (entry->result.decision == XSV_DECISION_ACCEPT) {
                trace_window_pre_state(server, &entry->result, entry->retried);
            }
            head_prepared = true;
            /* The state readback pump can dispatch client work and queue ABI
             * events (for example DESTROY from another connection's cleanup).
             * Re-drain them before treating this retry's LIMIT as a persistent
             * refusal. */
            continue;
        }
        (void)retry_pending_decision_v2(server);
        head_prepared = false;
    }
}

static void xsv_drain_events(struct server *server) {
    if (server->abi_v2) {
        xsv_drain_events_v2(server);
        return;
    }
    xsv_event event;
    for (;;) {
        memset(&event, 0, sizeof(event));
        event.header.size = sizeof(event);
        event.header.abi_version = xsv_abi_version();
        xsv_status status = xsv_next_event(server->xsv, &event);
        if (status == XSV_AGAIN) {
            return;
        }
        if (status != XSV_OK) {
            trace_json(server, "\"event\":\"xsv_event_error\",\"status\":\"%s\"",
                       status_name(status));
            return;
        }
        switch (event.header.tag) {
        case XSV_EVENT_UPSERT:
            xsv_surface_upsert(server, event.header.surface, event.data.upsert.x,
                               event.data.upsert.y, event.data.upsert.width,
                               event.data.upsert.height, event.data.upsert.stacking,
                               event.data.upsert.is_override_redirect, 0, 0);
            break;
        case XSV_EVENT_HIDE:
            xsv_surface_hide(server, event.header.surface, 0, 0);
            break;
        case XSV_EVENT_DESTROY:
            xsv_surface_destroy(server, event.header.surface, 0, 0);
            break;
        case XSV_EVENT_FRAME: {
            struct xsv_surface *surface = xsv_surface_by_id(server, event.header.surface);
            if (surface == NULL) {
                (void)release_frame(server, event.data.frame.token, false);
                break;
            }
            xsv_surface_present_frame(surface, event.data.frame.token,
                                      event.data.frame.pixels, event.data.frame.width,
                                      event.data.frame.height, event.data.frame.stride,
                                      event.data.frame.format);
            break;
        }
        default:
            break;
        }
    }
}

static bool xsv_pump_budget(struct server *server, uint32_t budget) {
    if (server->xsv == NULL) {
        return false;
    }
    xsv_dispatch(server->xsv, budget);
    if (!server->suppress_event_drain) {
        xsv_drain_events(server);
    }
    if (server->seat_active && server->x_surface_count == 0) {
        deactivate_seat(server);
    }
    /* The borrowed descriptor stays readable while the library has runnable
     * work, so a synchronous bridge can tell progress from a stall. */
    struct pollfd ready = {.fd = xsv_poll_fd(server->xsv), .events = POLLIN};
    return poll(&ready, 1, 0) > 0;
}

static void xsv_pump(struct server *server) {
    (void)xsv_pump_budget(server, DISPATCH_BUDGET);
}

static int handle_x_listen(int fd, uint32_t mask, void *data) {
    (void)mask;
    struct server *server = data;
    for (;;) {
        int client = accept4(fd, NULL, NULL, SOCK_NONBLOCK | SOCK_CLOEXEC);
        if (client < 0) {
            if (errno == EAGAIN || errno == EWOULDBLOCK) {
                return 0;
            }
            if (errno == EINTR) {
                continue;
            }
            trace_json(server, "\"event\":\"accept_error\",\"errno\":%d", errno);
            return 0;
        }
        uint32_t status =
            server->abi_v2
                ? (uint32_t)xsv_adopt_client_v2(server->xsv, client,
                                                XSV_CLIENT_APPLICATION)
                : (uint32_t)xsv_adopt_client(server->xsv, client);
        if (status != 0) {
            close(client);
            trace_json(server, "\"event\":\"adopt\",\"status\":\"%s\"",
                       abi_status_name(server, status));
        } else {
            trace_json(server, "\"event\":\"adopt\",\"status\":\"OK\"");
        }
        xsv_pump(server);
    }
}

static bool x_buttons_has(const uint64_t words[X_BUTTON_WORDS], uint32_t button) {
    return button < X_BUTTON_WORDS * 64 &&
           (words[button / 64] & (UINT64_C(1) << (button % 64))) != 0;
}

static void x_buttons_put(uint64_t words[X_BUTTON_WORDS], uint32_t button,
                          bool down) {
    if (button >= X_BUTTON_WORDS * 64) {
        return;
    }
    uint64_t bit = UINT64_C(1) << (button % 64);
    if (down) {
        words[button / 64] |= bit;
    } else {
        words[button / 64] &= ~bit;
    }
}

static bool x_buttons_any(const uint64_t words[X_BUTTON_WORDS]) {
    for (size_t i = 0; i < X_BUTTON_WORDS; i++) {
        if (words[i] != 0) {
            return true;
        }
    }
    return false;
}

/* ------------------------------------------------------------ host input */

#define HOST_INPUT_CAP_POINTER UINT32_C(1)
#define HOST_INPUT_CAP_KEYBOARD UINT32_C(2)
#define HOST_INPUT_CAP_TOUCH UINT32_C(4)
#define HOST_INPUT_CAP_SCROLL_VERTICAL UINT32_C(8)
#define HOST_INPUT_CAP_SCROLL_HORIZONTAL UINT32_C(16)
#define HOST_INPUT_CAP_POINTER_FULL \
    (HOST_INPUT_CAP_POINTER | HOST_INPUT_CAP_SCROLL_VERTICAL | \
     HOST_INPUT_CAP_SCROLL_HORIZONTAL)

static bool input_key_has(const uint64_t words[4], uint32_t keycode) {
    return keycode < 256 &&
           (words[keycode / 64] & (UINT64_C(1) << (keycode % 64))) != 0;
}

static void input_key_put(uint64_t words[4], uint32_t keycode, bool down) {
    if (keycode >= 256) {
        return;
    }
    uint64_t bit = UINT64_C(1) << (keycode % 64);
    if (down) {
        words[keycode / 64] |= bit;
    } else {
        words[keycode / 64] &= ~bit;
    }
}

static bool input_button_has(const uint64_t words[X_BUTTON_WORDS],
                             uint32_t button) {
    return button > 0 && button <= 255 &&
           (words[(button - 1) / 64] &
            (UINT64_C(1) << ((button - 1) % 64))) != 0;
}

static void input_button_put(uint64_t words[X_BUTTON_WORDS], uint32_t button,
                             bool down) {
    if (button == 0 || button > 255) {
        return;
    }
    uint64_t bit = UINT64_C(1) << ((button - 1) % 64);
    if (down) {
        words[(button - 1) / 64] |= bit;
    } else {
        words[(button - 1) / 64] &= ~bit;
    }
}

static bool input_buttons_any(const uint64_t words[X_BUTTON_WORDS]) {
    for (size_t index = 0; index < X_BUTTON_WORDS; index++) {
        if (words[index] != 0) {
            return true;
        }
    }
    return false;
}

static const char *input_role_name(enum host_input_role role) {
    switch (role) {
    case HOST_INPUT_ROLE_POINTER: return "pointer";
    case HOST_INPUT_ROLE_KEYBOARD: return "keyboard";
    case HOST_INPUT_ROLE_TOUCH: return "touch";
    }
    return "unknown";
}

static uint32_t input_role_capabilities(enum host_input_role role) {
    switch (role) {
    case HOST_INPUT_ROLE_POINTER: return HOST_INPUT_CAP_POINTER_FULL;
    case HOST_INPUT_ROLE_KEYBOARD: return HOST_INPUT_CAP_KEYBOARD;
    case HOST_INPUT_ROLE_TOUCH: return HOST_INPUT_CAP_TOUCH;
    }
    return 0;
}

static struct host_input_source *host_input_source_init(
    struct host_input_source *source, struct server *server,
    enum host_input_role role) {
    memset(source, 0, sizeof(*source));
    source->server = server;
    source->role = role;
    source->capabilities = input_role_capabilities(role);
    wl_list_init(&source->touch_slots);
    wl_list_insert(server->input_sources.prev, &source->link);
    return source;
}

static void host_input_source_clear_touches(struct host_input_source *source) {
    while (!wl_list_empty(&source->touch_slots)) {
        struct wl_list *item = source->touch_slots.next;
        struct host_input_touch_slot *slot =
            wl_container_of(item, slot, link);
        wl_list_remove(&slot->link);
        free(slot);
    }
    source->orphaned_touch_count = 0;
}

static xsv_status host_input_revoke_source(struct server *server,
                                           struct host_input_source *source);

static void host_input_source_destroy(struct host_input_source *source) {
    host_input_source_clear_touches(source);
    wl_list_remove(&source->link);
}

static struct host_input_source *host_input_source_by_pointer(
    struct server *server, struct wlr_pointer *pointer);
static struct host_input_source *host_input_source_by_touch(
    struct server *server, struct wlr_touch *touch);

static void host_pointer_source_destroy(struct host_pointer_source *pointer_source) {
    struct server *server = pointer_source->source.server;
    if (pointer_source->source.grant_id != 0) {
        (void)host_input_revoke_source(server, &pointer_source->source);
    }
    wl_list_remove(&pointer_source->destroy.link);
    host_input_source_destroy(&pointer_source->source);
    free(pointer_source);
}

static void host_pointer_destroy(struct wl_listener *listener, void *data) {
    (void)data;
    struct host_pointer_source *pointer_source =
        wl_container_of(listener, pointer_source, destroy);
    host_pointer_source_destroy(pointer_source);
}

static void add_pointer_source(struct server *server, struct wlr_pointer *pointer) {
    if (pointer == NULL || host_input_source_by_pointer(server, pointer) != NULL) {
        return;
    }
    struct host_pointer_source *pointer_source =
        calloc(1, sizeof(*pointer_source));
    if (pointer_source == NULL) {
        return;
    }
    pointer_source->pointer = pointer;
    host_input_source_init(&pointer_source->source, server,
                           HOST_INPUT_ROLE_POINTER);
    pointer_source->destroy.notify = host_pointer_destroy;
    wl_signal_add(&pointer->base.events.destroy, &pointer_source->destroy);
}

static void host_touch_destroy(struct wl_listener *listener, void *data) {
    (void)data;
    struct host_touch_source *touch_source =
        wl_container_of(listener, touch_source, destroy);
    struct server *server = touch_source->source.server;
    if (touch_source->source.grant_id != 0) {
        (void)host_input_revoke_source(server, &touch_source->source);
    }
    host_input_source_destroy(&touch_source->source);
    free(touch_source);
}

static void add_touch_source(struct server *server, struct wlr_touch *touch) {
    if (touch == NULL || host_input_source_by_touch(server, touch) != NULL) {
        return;
    }
    struct host_touch_source *touch_source =
        calloc(1, sizeof(*touch_source));
    if (touch_source == NULL) {
        return;
    }
    touch_source->touch = touch;
    touch_source->owns_touch = false;
    host_input_source_init(&touch_source->source, server,
                           HOST_INPUT_ROLE_TOUCH);
    touch_source->destroy.notify = host_touch_destroy;
    wl_signal_add(&touch->base.events.destroy, &touch_source->destroy);
}

static struct host_input_source *host_input_source_first(
    struct server *server, enum host_input_role role) {
    struct host_input_source *source;
    wl_list_for_each(source, &server->input_sources, link) {
        if (source->role == role) {
            return source;
        }
    }
    return NULL;
}

static struct host_input_source *host_input_source_by_pointer(
    struct server *server, struct wlr_pointer *pointer) {
    struct host_input_source *source;
    wl_list_for_each(source, &server->input_sources, link) {
        struct host_pointer_source *candidate =
            wl_container_of(source, candidate, source);
        if (candidate->source.role == HOST_INPUT_ROLE_POINTER &&
            candidate->pointer == pointer) {
            return &candidate->source;
        }
    }
    return NULL;
}

static struct host_input_source *host_input_source_by_touch(
    struct server *server, struct wlr_touch *touch) {
    struct host_input_source *source;
    wl_list_for_each(source, &server->input_sources, link) {
        struct host_touch_source *candidate =
            wl_container_of(source, candidate, source);
        if (candidate->source.role == HOST_INPUT_ROLE_TOUCH &&
            candidate->touch == touch) {
            return &candidate->source;
        }
    }
    return NULL;
}

static struct host_input_touch_slot *host_input_touch_find(
    struct host_input_source *source, int32_t wlr_id) {
    struct host_input_touch_slot *slot;
    wl_list_for_each(slot, &source->touch_slots, link) {
        if (slot->wlr_id == wlr_id) {
            return slot;
        }
    }
    return NULL;
}

static bool host_input_touch_is_orphaned(struct host_input_source *source,
                                         int32_t wlr_id) {
    for (size_t index = 0; index < source->orphaned_touch_count; index++) {
        if (source->orphaned_touch_ids[index] == wlr_id) {
            return true;
        }
    }
    return false;
}

static void host_input_touch_mark_orphaned(struct host_input_source *source,
                                           int32_t wlr_id) {
    if (host_input_touch_is_orphaned(source, wlr_id)) {
        return;
    }
    if (source->orphaned_touch_count < HOST_INPUT_MAX_ORPHANED_TOUCHES) {
        source->orphaned_touch_ids[source->orphaned_touch_count++] = wlr_id;
    }
}

static void host_input_touch_clear_orphaned(struct host_input_source *source,
                                            int32_t wlr_id) {
    for (size_t index = 0; index < source->orphaned_touch_count; index++) {
        if (source->orphaned_touch_ids[index] == wlr_id) {
            source->orphaned_touch_ids[index] =
                source->orphaned_touch_ids[--source->orphaned_touch_count];
            return;
        }
    }
}

static void host_input_trace_drop(struct server *server, uint32_t kind,
                                  uint32_t device, uint32_t detail,
                                  const char *reason) {
    trace_json(server,
               "\"event\":\"input_drop\",\"kind\":%u,\"device\":%u,"
               "\"detail\":%u,\"reason\":\"%s\"",
               kind, device, detail, reason);
}

static xsv_status host_input_submit_record(struct server *server,
                                           const xsv_host_input_v2 *input) {
    if (!server->host_input_enabled || !server->input_api.available) {
        return XSV_INVALID;
    }
    return server->input_api.submit(server->xsv, input, NULL);
}

static xsv_status host_input_install_keymap(struct server *server,
                                            const xsv_host_input_keymap_v2 *keymap) {
    if (!server->host_input_enabled || !server->input_api.available ||
        keymap->revision == 0 ||
        (server->host_input_keymap_revision != 0 &&
         keymap->revision <= server->host_input_keymap_revision)) {
        return XSV_INVALID;
    }
    xsv_status status = server->input_api.set_keymap(server->xsv, keymap);
    trace_json(server,
               "\"event\":\"input_keymap\",\"revision\":%llu,\"groups\":%u,"
               "\"status\":\"%s\"",
               (unsigned long long)keymap->revision, keymap->num_groups,
               status_name(status));
    if (status == XSV_OK) {
        server->host_input_keymap_revision = keymap->revision;
        server->host_input_layout_group = 0;
        struct tiny_keyboard *keyboard;
        wl_list_for_each(keyboard, &server->keyboards, link) {
            keyboard->last_layout_group = 0;
        }
        server->pending_keymap_valid = false;
        xsv_pump(server);
    } else if (status == XSV_BUSY) {
        server->pending_keymap = *keymap;
        server->pending_keymap_valid = true;
    }
    return status;
}

static void host_input_retry_pending_keymap(struct server *server) {
    if (!server->pending_keymap_valid || !server->host_input_enabled) {
        return;
    }
    bool any_down = false;
    struct host_input_source *source;
    wl_list_for_each(source, &server->input_sources, link) {
        for (size_t index = 0; index < 4; index++) {
            if (source->keys_down[index] != 0) {
                any_down = true;
                break;
            }
        }
    }
    if (any_down) {
        return;
    }
    (void)host_input_install_keymap(server, &server->pending_keymap);
}

static xsv_status host_input_grant_source(struct server *server,
                                          struct host_input_source *source) {
    if (!server->host_input_enabled) {
        return XSV_INVALID;
    }
    if (source->grant_id != 0) {
        return XSV_OK;
    }
    if (!server->seat_active || server->input_locked) {
        return XSV_BUSY;
    }
    uint32_t id = server->host_input_next_grant_id;
    xsv_status status = XSV_LIMIT;
    if (id >= 4 && id <= UINT16_MAX) {
        xsv_host_input_v2 input;
        host_input_fill(&input, XSV_HOST_INPUT_KIND_GRANT_DEVICE, id, now_ms(),
                        0, 0, source->capabilities, 0);
        status = host_input_submit_record(server, &input);
    }
    trace_json(server,
               "\"event\":\"input_grant\",\"role\":\"%s\",\"device\":%u,"
               "\"capabilities\":%u,\"status\":\"%s\"",
               input_role_name(source->role), id, source->capabilities,
               status_name(status));
    if (status == XSV_OK) {
        source->grant_id = id;
        server->host_input_next_grant_id = id + 1;
        xsv_pump(server);
    }
    return status;
}

static xsv_status host_input_grant_devices(struct server *server) {
    if (!server->host_input_enabled) {
        return XSV_INVALID;
    }
    if (!server->seat_active || server->input_locked) {
        return XSV_BUSY;
    }
    xsv_status first = XSV_OK;
    for (int role = HOST_INPUT_ROLE_POINTER; role <= HOST_INPUT_ROLE_TOUCH;
         role++) {
        struct host_input_source *source;
        wl_list_for_each(source, &server->input_sources, link) {
            if ((int)source->role != role || source->grant_id != 0) {
                continue;
            }
            xsv_status status = host_input_grant_source(server, source);
            if (status != XSV_OK && first == XSV_OK) {
                first = status;
            }
        }
    }
    return first;
}

static xsv_status host_input_revoke_source(struct server *server,
                                           struct host_input_source *source) {
    if (!server->host_input_enabled) {
        return XSV_INVALID;
    }
    if (source == NULL) {
        return XSV_NOT_FOUND;
    }
    uint32_t id = source->grant_id;
    xsv_status status = XSV_OK;
    if (id == 0) {
        status = XSV_NOT_FOUND;
    } else {
        xsv_host_input_v2 input;
        host_input_fill(&input, XSV_HOST_INPUT_KIND_REVOKE_DEVICE, id,
                        now_ms(), 0, 0, 0, 0);
        status = host_input_submit_record(server, &input);
    }
    trace_json(server,
               "\"event\":\"input_revoke\",\"role\":\"%s\",\"device\":%u,"
               "\"status\":\"%s\"",
               input_role_name(source->role), id, status_name(status));
    if ((status == XSV_OK || status == XSV_NOT_FOUND) && id != 0) {
        source->grant_id = 0;
        if (source->role == HOST_INPUT_ROLE_POINTER) {
            for (size_t i = 0; i < X_BUTTON_WORDS; i++) {
                source->buttons_orphaned[i] |= source->buttons_held[i];
                source->buttons_held[i] = 0;
            }
        } else if (source->role == HOST_INPUT_ROLE_KEYBOARD) {
            for (size_t i = 0; i < 4; i++) {
                source->keys_orphaned[i] |= source->keys_held[i];
                source->keys_held[i] = 0;
                source->keys_down[i] = 0;
            }
        } else if (source->role == HOST_INPUT_ROLE_TOUCH) {
            struct host_input_touch_slot *slot;
            wl_list_for_each(slot, &source->touch_slots, link) {
                host_input_touch_mark_orphaned(source, slot->wlr_id);
            }
            while (!wl_list_empty(&source->touch_slots)) {
                struct wl_list *item = source->touch_slots.next;
                struct host_input_touch_slot *slot =
                    wl_container_of(item, slot, link);
                wl_list_remove(&slot->link);
                free(slot);
            }
        }
        if (status == XSV_OK) {
            xsv_pump(server);
        }
    }
    return status;
}

static void host_input_forget_all(struct server *server) {
    if (!server->host_input_enabled) {
        return;
    }
    server->host_input_layout_group = 0;
    struct tiny_keyboard *keyboard;
    wl_list_for_each(keyboard, &server->keyboards, link) {
        keyboard->last_layout_group = 0;
    }
    struct host_input_source *source;
    wl_list_for_each(source, &server->input_sources, link) {
        source->grant_id = 0;
        if (source->role == HOST_INPUT_ROLE_POINTER) {
            for (size_t i = 0; i < X_BUTTON_WORDS; i++) {
                source->buttons_orphaned[i] |= source->buttons_held[i];
                source->buttons_held[i] = 0;
            }
        } else if (source->role == HOST_INPUT_ROLE_KEYBOARD) {
            for (size_t i = 0; i < 4; i++) {
                source->keys_orphaned[i] |= source->keys_held[i];
                source->keys_held[i] = 0;
                source->keys_down[i] = 0;
            }
        } else if (source->role == HOST_INPUT_ROLE_TOUCH) {
            struct host_input_touch_slot *slot;
            wl_list_for_each(slot, &source->touch_slots, link) {
                host_input_touch_mark_orphaned(source, slot->wlr_id);
            }
            while (!wl_list_empty(&source->touch_slots)) {
                struct wl_list *touch_item = source->touch_slots.next;
                struct host_input_touch_slot *slot =
                    wl_container_of(touch_item, slot, link);
                wl_list_remove(&slot->link);
                free(slot);
            }
        }
    }
}

static xsv_status host_input_submit_pointer(struct server *server,
                                            struct host_input_source *source,
                                            uint32_t kind, uint32_t button,
                                            uint64_t time_ms) {
    if (server->input_locked) {
        if (source != NULL) {
            host_input_trace_drop(server, kind, source->grant_id, button,
                                  "locked");
            if (kind == XSV_HOST_INPUT_KIND_BUTTON_PRESS) {
                input_button_put(source->buttons_orphaned, button, true);
            }
        }
        return XSV_BUSY;
    }
    if (!server->seat_active) {
        host_input_trace_drop(server, kind,
                              source != NULL ? source->grant_id : 0,
                              button, "inactive");
        return XSV_BUSY;
    }
    if (source == NULL || source->grant_id == 0) {
        host_input_trace_drop(server, kind,
                              source != NULL ? source->grant_id : 0,
                              button, "revoked");
        return XSV_NOT_FOUND;
    }
    if (kind == XSV_HOST_INPUT_KIND_BUTTON_RELEASE &&
        input_button_has(source->buttons_orphaned, button)) {
        input_button_put(source->buttons_orphaned, button, false);
        host_input_trace_drop(server, kind, source->grant_id, button,
                              "orphaned");
        return XSV_NOT_FOUND;
    }
    xsv_host_input_v2 input;
    int32_t x = (int32_t)server->cursor->x;
    int32_t y = (int32_t)server->cursor->y;
    uint32_t detail = (kind == XSV_HOST_INPUT_KIND_MOTION) ? 0 : button;
    host_input_fill(&input, kind, source->grant_id, time_ms, x, y, detail, 0);
    xsv_status status = host_input_submit_record(server, &input);
    trace_json(server,
               "\"event\":\"input_submit\",\"kind\":%u,\"device\":%u,"
               "\"detail\":%u,\"x\":%d,\"y\":%d,\"delta\":0,\"status\":\"%s\"",
               kind, input.device_id, input.detail, input.root_x, input.root_y,
               status_name(status));
    if (status == XSV_OK) {
        input_button_put(source->buttons_orphaned, button, false);
        if (kind == XSV_HOST_INPUT_KIND_BUTTON_PRESS) {
            input_button_put(source->buttons_held, button, true);
        } else if (kind == XSV_HOST_INPUT_KIND_BUTTON_RELEASE) {
            input_button_put(source->buttons_held, button, false);
        }
        xsv_pump(server);
    }
    return status;
}

static xsv_status host_input_submit_scroll(struct server *server,
                                           struct host_input_source *source,
                                           uint32_t axis, int64_t delta,
                                           uint64_t time_ms) {
    if (server->input_locked) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_SCROLL,
                              source != NULL ? source->grant_id : 0, axis,
                              "locked");
        return XSV_BUSY;
    }
    if (!server->seat_active) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_SCROLL,
                              source != NULL ? source->grant_id : 0, axis,
                              "inactive");
        return XSV_BUSY;
    }
    if (source == NULL || source->grant_id == 0) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_SCROLL,
                              source != NULL ? source->grant_id : 0, axis,
                              "revoked");
        return XSV_NOT_FOUND;
    }
    xsv_status status = XSV_OK;
    int64_t remaining = delta;
    while (remaining != 0) {
        int64_t chunk = remaining;
        if (chunk > HOST_INPUT_SCROLL_MAX) {
            chunk = HOST_INPUT_SCROLL_MAX;
        } else if (chunk < -HOST_INPUT_SCROLL_MAX) {
            chunk = -HOST_INPUT_SCROLL_MAX;
        }
        xsv_host_input_v2 input;
        host_input_fill(&input, XSV_HOST_INPUT_KIND_SCROLL, source->grant_id,
                        time_ms, 0, 0, axis, chunk);
        status = host_input_submit_record(server, &input);
        trace_json(server,
                   "\"event\":\"input_submit\",\"kind\":%u,\"device\":%u,"
                   "\"detail\":%u,\"x\":0,\"y\":0,\"delta\":%lld,"
                   "\"status\":\"%s\"",
                   XSV_HOST_INPUT_KIND_SCROLL, input.device_id, input.detail,
                   (long long)input.delta, status_name(status));
        if (status != XSV_OK) {
            break;
        }
        xsv_pump(server);
        remaining -= chunk;
    }
    return status;
}

static xsv_status host_input_submit_key(struct server *server,
                                        struct host_input_source *source,
                                        uint32_t keycode, bool pressed,
                                        uint64_t time_ms) {
    uint32_t kind =
        pressed ? XSV_HOST_INPUT_KIND_KEY_PRESS : XSV_HOST_INPUT_KIND_KEY_RELEASE;
    if (source == NULL) {
        host_input_trace_drop(server, kind, 0, keycode, "revoked");
        return XSV_NOT_FOUND;
    }
    if (!pressed && input_key_has(source->keys_orphaned, keycode)) {
        input_key_put(source->keys_orphaned, keycode, false);
        host_input_trace_drop(server, kind, source->grant_id, keycode,
                              "orphaned");
        return XSV_NOT_FOUND;
    }
    if (server->input_locked) {
        if (pressed) {
            input_key_put(source->keys_orphaned, keycode, true);
        }
        host_input_trace_drop(server, kind, source->grant_id, keycode,
                              "locked");
        return XSV_BUSY;
    }
    if (!server->seat_active) {
        host_input_trace_drop(server, kind, source->grant_id, keycode,
                              "inactive");
        return XSV_BUSY;
    }
    if (source->grant_id == 0) {
        host_input_trace_drop(server, kind, 0, keycode, "revoked");
        return XSV_NOT_FOUND;
    }
    bool repeat = pressed && input_key_has(source->keys_down, keycode);
    if (pressed) {
        input_key_put(source->keys_orphaned, keycode, false);
    }
    xsv_host_input_v2 input;
    host_input_fill(&input, kind, source->grant_id, time_ms, 0, 0,
                    keycode, 0);
    xsv_status status = host_input_submit_record(server, &input);
    trace_json(server,
               "\"event\":\"input_submit\",\"kind\":%u,\"device\":%u,"
               "\"detail\":%u,\"x\":0,\"y\":0,\"delta\":0,\"status\":\"%s\"",
               kind, input.device_id, input.detail, status_name(status));
    if (status == XSV_OK) {
        if (!repeat) {
            input_key_put(source->keys_held, keycode, pressed);
            input_key_put(source->keys_down, keycode, pressed);
        }
        if (!pressed) {
            input_key_put(source->keys_down, keycode, false);
        }
        xsv_pump(server);
        host_input_retry_pending_keymap(server);
    }
    return status;
}

static xsv_status host_input_set_group(struct server *server, uint32_t group,
                                       bool latch, uint64_t time_ms) {
    if (!server->host_input_enabled) {
        return XSV_INVALID;
    }
    if (server->input_locked || !server->seat_active) {
        trace_json(server,
                   "\"event\":\"input_set_group\",\"group\":%u,\"latch\":%s,"
                   "\"status\":\"%s\"",
                   group, latch ? "true" : "false",
                   status_name(XSV_BUSY));
        return XSV_BUSY;
    }
    uint32_t detail = (group & 0xffu) | (latch ? 0x100u : 0u);
    xsv_host_input_v2 input;
    host_input_fill(&input, XSV_HOST_INPUT_KIND_SET_GROUP, 3, time_ms, 0, 0,
                    detail, 0);
    xsv_status status = host_input_submit_record(server, &input);
    trace_json(server,
               "\"event\":\"input_set_group\",\"group\":%u,\"latch\":%s,"
               "\"status\":\"%s\"",
               group, latch ? "true" : "false", status_name(status));
    if (status == XSV_OK) {
        if (!latch) {
            server->host_input_layout_group = group;
        }
        xsv_pump(server);
    }
    return status;
}

static xsv_status host_input_reload_keymap(struct server *server) {
    if (!server->host_input_enabled) {
        return XSV_INVALID;
    }
    if (server->host_input_keymap_revision == UINT64_MAX) {
        return XSV_LIMIT;
    }
    xsv_host_input_keymap_v2 keymap;
    host_input_build_fixture_keymap(&keymap,
                                    server->host_input_keymap_revision + 1);
    return host_input_install_keymap(server, &keymap);
}

static void host_input_host_keymap_changed(struct server *server,
                                           struct tiny_keyboard *keyboard) {
    if (!server->host_input_enabled || keyboard == NULL ||
        keyboard->wlr_keyboard == NULL ||
        keyboard->wlr_keyboard->keymap == NULL) {
        return;
    }
    if (server->host_input_keymap_revision == UINT64_MAX) {
        return;
    }
    xsv_host_input_keymap_v2 keymap;
    if (!host_input_keymap_from_xkb(keyboard->wlr_keyboard->keymap,
                                    server->host_input_keymap_revision + 1,
                                    &keymap)) {
        trace_json(server,
                   "\"event\":\"input_keymap\",\"revision\":%llu,"
                   "\"status\":\"UNSUPPORTED\"",
                   (unsigned long long)(server->host_input_keymap_revision + 1));
        return;
    }
    (void)host_input_install_keymap(server, &keymap);
}

static void host_input_sync_xkb_group(struct server *server,
                                      struct tiny_keyboard *keyboard) {
    if (!server->host_input_enabled || server->input_locked ||
        !server->seat_active || keyboard == NULL ||
        keyboard->wlr_keyboard == NULL ||
        keyboard->wlr_keyboard->xkb_state == NULL ||
        keyboard->source.grant_id == 0) {
        return;
    }
    xkb_layout_index_t group = xkb_state_serialize_layout(
        keyboard->wlr_keyboard->xkb_state, XKB_STATE_LAYOUT_LOCKED);
    if (group == keyboard->last_layout_group) {
        return;
    }
    keyboard->last_layout_group = group;
    if (group != server->host_input_layout_group) {
        (void)host_input_set_group(server, group, false, now_ms());
    }
}

static void host_input_touch_root_coords(struct server *server,
                                         struct wlr_touch *touch, double x,
                                         double y, int32_t *root_x,
                                         int32_t *root_y) {
    double lx = 0;
    double ly = 0;
    wlr_cursor_absolute_to_layout_coords(server->cursor, &touch->base, x, y,
                                         &lx, &ly);
    int64_t rx = (int64_t)llround(lx);
    int64_t ry = (int64_t)llround(ly);
    if (server->output_width > 0) {
        if (rx < 0) rx = 0;
        if (rx >= server->output_width) rx = server->output_width - 1;
    }
    if (server->output_height > 0) {
        if (ry < 0) ry = 0;
        if (ry >= server->output_height) ry = server->output_height - 1;
    }
    *root_x = (int32_t)rx;
    *root_y = (int32_t)ry;
}

static void host_input_touch_down(struct server *server,
                                  struct host_input_source *source,
                                  struct wlr_touch *touch, int32_t wlr_id,
                                  double x, double y, uint64_t time_ms) {
    if (!server->host_input_enabled || source == NULL) {
        return;
    }
    if (server->input_locked) {
        host_input_touch_mark_orphaned(source, wlr_id);
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_BEGIN,
                              source->grant_id, 0, "locked");
        return;
    }
    if (!server->seat_active) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_BEGIN,
                              source->grant_id, 0, "inactive");
        return;
    }
    if (source->grant_id == 0) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_BEGIN, 0, 0,
                              "revoked");
        return;
    }
    if (host_input_touch_is_orphaned(source, wlr_id)) {
        host_input_touch_clear_orphaned(source, wlr_id);
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_BEGIN,
                              source->grant_id, 0, "orphaned");
        return;
    }
    if (host_input_touch_find(source, wlr_id) != NULL) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_BEGIN,
                              source->grant_id, 0, "duplicate_touch");
        return;
    }
    if (wl_list_length(&source->touch_slots) >= 32) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_BEGIN,
                              source->grant_id, 0, "touch_limit");
        return;
    }
    uint32_t touch_id = server->host_input_next_touch_id;
    if (touch_id == 0) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_BEGIN,
                              source->grant_id, 0, "touch_id_limit");
        return;
    }
    struct host_input_touch_slot *slot = calloc(1, sizeof(*slot));
    if (slot == NULL) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_BEGIN,
                              source->grant_id, 0, "touch_limit");
        return;
    }
    int32_t root_x = 0;
    int32_t root_y = 0;
    host_input_touch_root_coords(server, touch, x, y, &root_x, &root_y);
    xsv_host_input_v2 input;
    host_input_fill(&input, XSV_HOST_INPUT_KIND_TOUCH_BEGIN, source->grant_id,
                    time_ms, root_x, root_y, touch_id, 0);
    xsv_status status = host_input_submit_record(server, &input);
    trace_json(server,
               "\"event\":\"input_submit\",\"kind\":%u,\"device\":%u,"
               "\"detail\":%u,\"wlr_touch\":%d,\"x\":%d,\"y\":%d,"
               "\"delta\":0,\"status\":\"%s\"",
               XSV_HOST_INPUT_KIND_TOUCH_BEGIN, input.device_id, input.detail, wlr_id,
               input.root_x, input.root_y, status_name(status));
    if (status == XSV_OK) {
        slot->wlr_id = wlr_id;
        slot->touch_id = touch_id;
        slot->grant_id = source->grant_id;
        slot->x = root_x;
        slot->y = root_y;
        wl_list_insert(source->touch_slots.prev, &slot->link);
        server->host_input_next_touch_id = touch_id + 1;
        xsv_pump(server);
    } else {
        free(slot);
    }
}

static void host_input_touch_motion(struct server *server,
                                    struct host_input_source *source,
                                    struct wlr_touch *touch, int32_t wlr_id,
                                    double x, double y, uint64_t time_ms) {
    if (!server->host_input_enabled || source == NULL) {
        return;
    }
    struct host_input_touch_slot *slot =
        host_input_touch_find(source, wlr_id);
    if (server->input_locked || !server->seat_active ||
        source->grant_id == 0 || slot == NULL) {
        const char *reason =
            server->input_locked
                ? "locked"
                : !server->seat_active
                      ? "inactive"
                      : source->grant_id == 0 ? "revoked" : "unknown_touch";
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_UPDATE,
                              source->grant_id,
                              slot != NULL ? slot->touch_id : 0, reason);
        return;
    }
    if (slot->grant_id != source->grant_id) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_UPDATE,
                              source->grant_id, slot->touch_id, "revoked");
        return;
    }
    int32_t root_x = 0;
    int32_t root_y = 0;
    host_input_touch_root_coords(server, touch, x, y, &root_x, &root_y);
    xsv_host_input_v2 input;
    host_input_fill(&input, XSV_HOST_INPUT_KIND_TOUCH_UPDATE, source->grant_id,
                    time_ms, root_x, root_y, slot->touch_id, 0);
    xsv_status status = host_input_submit_record(server, &input);
    trace_json(server,
               "\"event\":\"input_submit\",\"kind\":%u,\"device\":%u,"
               "\"detail\":%u,\"wlr_touch\":%d,\"x\":%d,\"y\":%d,"
               "\"delta\":0,\"status\":\"%s\"",
               XSV_HOST_INPUT_KIND_TOUCH_UPDATE, input.device_id, input.detail,
               wlr_id, input.root_x, input.root_y, status_name(status));
    if (status == XSV_OK) {
        slot->x = root_x;
        slot->y = root_y;
        xsv_pump(server);
    } else if (status == XSV_NOT_FOUND) {
        wl_list_remove(&slot->link);
        free(slot);
    }
}

static void host_input_touch_end(struct server *server,
                                 struct host_input_source *source,
                                 int32_t wlr_id, uint64_t time_ms,
                                 bool cancel) {
    if (!server->host_input_enabled || source == NULL) {
        return;
    }
    struct host_input_touch_slot *slot =
        host_input_touch_find(source, wlr_id);
    if (server->input_locked || !server->seat_active ||
        source->grant_id == 0 || slot == NULL) {
        if (slot == NULL && !cancel && !server->input_locked &&
            server->seat_active && source->grant_id != 0 &&
            host_input_touch_is_orphaned(source, wlr_id)) {
            host_input_touch_clear_orphaned(source, wlr_id);
            host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_END,
                                  source->grant_id, 0, "orphaned");
            return;
        }
        const char *reason =
            cancel ? "cancel"
                   : server->input_locked
                         ? "locked"
                         : !server->seat_active
                               ? "inactive"
                               : source->grant_id == 0 ? "revoked"
                                                       : "unknown_touch";
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_END,
                              source->grant_id,
                              slot != NULL ? slot->touch_id : 0, reason);
        if (slot != NULL) {
            host_input_touch_mark_orphaned(source, wlr_id);
            wl_list_remove(&slot->link);
            free(slot);
        }
        return;
    }
    if (slot->grant_id != source->grant_id) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_TOUCH_END,
                              source->grant_id, slot->touch_id, "revoked");
        wl_list_remove(&slot->link);
        free(slot);
        return;
    }
    xsv_host_input_v2 input;
    host_input_fill(&input, XSV_HOST_INPUT_KIND_TOUCH_END, source->grant_id,
                    time_ms, slot->x, slot->y, slot->touch_id, 0);
    xsv_status status = host_input_submit_record(server, &input);
    trace_json(server,
               "\"event\":\"input_submit\",\"kind\":%u,\"device\":%u,"
               "\"detail\":%u,\"wlr_touch\":%d,\"x\":%d,\"y\":%d,"
               "\"delta\":0,\"status\":\"%s\"",
               XSV_HOST_INPUT_KIND_TOUCH_END, input.device_id, input.detail, wlr_id,
               input.root_x, input.root_y, status_name(status));
    if (status == XSV_OK || status == XSV_NOT_FOUND) {
        host_input_touch_mark_orphaned(source, wlr_id);
        wl_list_remove(&slot->link);
        free(slot);
    }
    if (status == XSV_OK) {
        xsv_pump(server);
    }
}

static void server_cursor_touch_down(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, cursor_touch_down);
    struct wlr_touch_down_event *event = data;
    struct host_input_source *source =
        host_input_source_by_touch(server, event->touch);
    host_input_touch_down(server, source, event->touch, event->touch_id,
                          event->x, event->y, event->time_msec);
}

static void server_cursor_touch_motion(struct wl_listener *listener,
                                       void *data) {
    struct server *server =
        wl_container_of(listener, server, cursor_touch_motion);
    struct wlr_touch_motion_event *event = data;
    struct host_input_source *source =
        host_input_source_by_touch(server, event->touch);
    host_input_touch_motion(server, source, event->touch, event->touch_id,
                            event->x, event->y, event->time_msec);
}

static void server_cursor_touch_up(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, cursor_touch_up);
    struct wlr_touch_up_event *event = data;
    struct host_input_source *source =
        host_input_source_by_touch(server, event->touch);
    host_input_touch_end(server, source, event->touch_id, event->time_msec,
                         false);
}

static void server_cursor_touch_cancel(struct wl_listener *listener,
                                       void *data) {
    struct server *server =
        wl_container_of(listener, server, cursor_touch_cancel);
    struct wlr_touch_cancel_event *event = data;
    struct host_input_source *source =
        host_input_source_by_touch(server, event->touch);
    host_input_touch_end(server, source, event->touch_id, event->time_msec,
                         true);
}

static void server_cursor_touch_frame(struct wl_listener *listener, void *data) {
    (void)listener;
    (void)data;
}

/* --------------------------------------------------- virtual touch device */

static const struct wlr_touch_impl virtual_touch_device_impl = {
    .name = "xsv-virtual-touch",
};

static void host_touch_source_destroy(struct host_touch_source *touch_source) {
    struct server *server = touch_source->source.server;
    if (touch_source->source.grant_id != 0) {
        (void)host_input_revoke_source(server, &touch_source->source);
    }
    if (touch_source->owns_touch) {
        wlr_cursor_detach_input_device(server->cursor,
                                       &touch_source->embedded_touch.base);
        wlr_touch_finish(&touch_source->embedded_touch);
    } else if (touch_source->destroy.link.prev != NULL) {
        wl_list_remove(&touch_source->destroy.link);
    }
    host_input_source_destroy(&touch_source->source);
    free(touch_source);
}

static void virtual_touch_resource_destroy(struct wl_resource *resource) {
    struct host_touch_source *touch_source =
        wl_resource_get_user_data(resource);
    if (touch_source != NULL) {
        touch_source->resource = NULL;
        host_touch_source_destroy(touch_source);
    }
}

static void virtual_touch_handle_down(struct wl_client *client,
                                      struct wl_resource *resource,
                                      int32_t touch_id, wl_fixed_t x,
                                      wl_fixed_t y) {
    (void)client;
    struct host_touch_source *touch_source =
        wl_resource_get_user_data(resource);
    if (touch_source == NULL) {
        return;
    }
    struct wlr_touch_down_event event = {
        .touch = &touch_source->embedded_touch,
        .time_msec = (uint32_t)now_ms(),
        .touch_id = touch_id,
        .x = wl_fixed_to_double(x),
        .y = wl_fixed_to_double(y),
    };
    wl_signal_emit_mutable(&touch_source->embedded_touch.events.down, &event);
}

static void virtual_touch_handle_motion(struct wl_client *client,
                                        struct wl_resource *resource,
                                        int32_t touch_id, wl_fixed_t x,
                                        wl_fixed_t y) {
    (void)client;
    struct host_touch_source *touch_source =
        wl_resource_get_user_data(resource);
    if (touch_source == NULL) {
        return;
    }
    struct wlr_touch_motion_event event = {
        .touch = &touch_source->embedded_touch,
        .time_msec = (uint32_t)now_ms(),
        .touch_id = touch_id,
        .x = wl_fixed_to_double(x),
        .y = wl_fixed_to_double(y),
    };
    wl_signal_emit_mutable(&touch_source->embedded_touch.events.motion, &event);
}

static void virtual_touch_handle_up(struct wl_client *client,
                                    struct wl_resource *resource,
                                    int32_t touch_id) {
    (void)client;
    struct host_touch_source *touch_source =
        wl_resource_get_user_data(resource);
    if (touch_source == NULL) {
        return;
    }
    struct wlr_touch_up_event event = {
        .touch = &touch_source->embedded_touch,
        .time_msec = (uint32_t)now_ms(),
        .touch_id = touch_id,
    };
    wl_signal_emit_mutable(&touch_source->embedded_touch.events.up, &event);
}

static void virtual_touch_handle_frame(struct wl_client *client,
                                       struct wl_resource *resource) {
    (void)client;
    struct host_touch_source *touch_source =
        wl_resource_get_user_data(resource);
    if (touch_source == NULL) {
        return;
    }
    wl_signal_emit_mutable(&touch_source->embedded_touch.events.frame, NULL);
}

static void virtual_touch_handle_destroy(struct wl_client *client,
                                         struct wl_resource *resource) {
    (void)client;
    wl_resource_destroy(resource);
}

static const struct xsv_virtual_touch_v1_interface virtual_touch_interface = {
    .down = virtual_touch_handle_down,
    .motion = virtual_touch_handle_motion,
    .up = virtual_touch_handle_up,
    .frame = virtual_touch_handle_frame,
    .destroy = virtual_touch_handle_destroy,
};

static void virtual_touch_bind(struct wl_client *client, void *data,
                               uint32_t version, uint32_t id) {
    struct server *server = data;
    struct wl_resource *resource =
        wl_resource_create(client, &xsv_virtual_touch_v1_interface, version, id);
    if (resource == NULL) {
        wl_client_post_no_memory(client);
        return;
    }
    struct host_touch_source *touch_source =
        calloc(1, sizeof(*touch_source));
    if (touch_source == NULL) {
        wl_resource_destroy(resource);
        wl_client_post_no_memory(client);
        return;
    }
    touch_source->resource = resource;
    touch_source->owns_touch = true;
    host_input_source_init(&touch_source->source, server,
                           HOST_INPUT_ROLE_TOUCH);
    touch_source->touch = &touch_source->embedded_touch;
    wlr_touch_init(&touch_source->embedded_touch, &virtual_touch_device_impl,
                   "xsv-virtual-touch");
    wlr_cursor_attach_input_device(server->cursor,
                                   &touch_source->embedded_touch.base);
    wl_resource_set_implementation(resource, &virtual_touch_interface,
                                   touch_source, virtual_touch_resource_destroy);
}

/* --------------------------------------------------------- seat handoff */

static void deactivate_seat(struct server *server) {
    if (!server->seat_active) {
        return;
    }
    xsv_status status = xsv_inject_input(server->xsv, &(xsv_input){
        .size = sizeof(xsv_input),
        .abi_version = xsv_abi_version(),
        .kind = XSV_INPUT_DEACTIVATE,
        .x = (int32_t)server->cursor->x,
        .y = (int32_t)server->cursor->y,
        .time = now_ms(),
    });
    trace_json(server, "\"event\":\"seat\",\"active\":false,\"status\":\"%s\"",
               status_name(status));
    server->seat_active = false;
    /* Presses already accepted by X keep their receiver; a later release
     * must not surface on the native scene. */
    for (size_t i = 0; i < X_BUTTON_WORDS; i++) {
        server->x_buttons_orphaned[i] |= server->x_buttons_held[i];
        server->x_buttons_held[i] = 0;
    }
    host_input_forget_all(server);
    /* The library has not committed the cancellation yet; a positive-budget
     * dispatch does that before anything else (C-21). */
    xsv_pump(server);
    focus_native(server, server->focused_native);
    server->focused_x_window = 0;
    server->focused_x_surface_id = 0;
    server->focused_x_generation = 0;
}

static void activate_seat(struct server *server, double x, double y) {
    if (server->seat_active || server->input_locked) {
        return;
    }
    xsv_status status = xsv_inject_input(server->xsv, &(xsv_input){
        .size = sizeof(xsv_input),
        .abi_version = xsv_abi_version(),
        .kind = XSV_INPUT_ACTIVATE,
        .x = (int32_t)x,
        .y = (int32_t)y,
        .time = now_ms(),
    });
    server->seat_active = true;
    trace_json(server, "\"event\":\"seat\",\"active\":true,\"x\":%d,\"y\":%d,\"status\":\"%s\"",
               (int)x, (int)y, status_name(status));
    /* Commit the activation before ordinary input is accepted (C-23). */
    xsv_pump(server);
    if (server->host_input_enabled && !server->input_locked) {
        (void)host_input_grant_devices(server);
        xsv_pump(server);
    }
    wlr_seat_keyboard_notify_clear_focus(server->seat);
    wlr_seat_pointer_clear_focus(server->seat);
}

static xsv_status inject_pointer(struct server *server,
                                 struct wlr_pointer *pointer, uint32_t kind,
                                 uint32_t button, uint32_t time) {
    if (server->host_input_enabled) {
        struct host_input_source *source =
            pointer != NULL
                ? host_input_source_by_pointer(server, pointer)
                : host_input_source_first(server, HOST_INPUT_ROLE_POINTER);
        uint32_t input_kind =
            kind == XSV_INPUT_MOTION
                ? XSV_HOST_INPUT_KIND_MOTION
                : (kind == XSV_INPUT_BUTTON_PRESS ? XSV_HOST_INPUT_KIND_BUTTON_PRESS
                                                  : XSV_HOST_INPUT_KIND_BUTTON_RELEASE);
        return host_input_submit_pointer(server, source, input_kind, button,
                                         time);
    }
    xsv_status status = xsv_inject_input(server->xsv, &(xsv_input){
        .size = sizeof(xsv_input),
        .abi_version = xsv_abi_version(),
        .kind = kind,
        .x = (int32_t)server->cursor->x,
        .y = (int32_t)server->cursor->y,
        .button = button,
        .time = time,
    });
    trace_json(server,
               "\"event\":\"route\",\"kind\":\"pointer\",\"to\":\"x\",\"action\":%u,"
               "\"x\":%d,\"y\":%d,\"button\":%u,\"status\":\"%s\"",
               kind, (int)server->cursor->x, (int)server->cursor->y, button,
               status_name(status));
    xsv_pump(server);
    return status;
}

static void inject_key(struct server *server, uint32_t keycode, bool pressed,
                       uint32_t time) {
    if (server->host_input_enabled) {
        struct host_input_source *source =
            host_input_source_first(server, HOST_INPUT_ROLE_KEYBOARD);
        (void)host_input_submit_key(server, source, keycode, pressed, time);
        return;
    }
    xsv_status status = xsv_inject_input(server->xsv, &(xsv_input){
        .size = sizeof(xsv_input),
        .abi_version = xsv_abi_version(),
        .kind = pressed ? XSV_INPUT_KEY_PRESS : XSV_INPUT_KEY_RELEASE,
        .x = (int32_t)server->cursor->x,
        .y = (int32_t)server->cursor->y,
        .keycode = keycode,
        .time = time,
    });
    trace_json(server,
               "\"event\":\"route\",\"kind\":\"key\",\"to\":\"x\",\"keycode\":%u,"
               "\"state\":\"%s\",\"status\":\"%s\"",
               keycode, pressed ? "press" : "release", status_name(status));
    xsv_pump(server);
}

/* --------------------------------------------------------------- hit test */

static struct node_tag *tag_at(struct server *server, double lx, double ly) {
    /* Decorative frame strips stay visible but never take input: hide them
     * during the hit test so an underlying window control remains reachable. */
    for (struct wl_list *item = server->xsurfaces.next;
         item != &server->xsurfaces; item = item->next) {
        struct xsv_surface *surface = wl_container_of(item, surface, link);
        for (int index = CHROME_TOP; index <= CHROME_RIGHT; index++) {
            if (surface->chrome[index] != NULL &&
                surface->chrome[index]->node.enabled) {
                wlr_scene_node_set_enabled(&surface->chrome[index]->node, false);
            }
        }
    }
    double sx = 0;
    double sy = 0;
    struct wlr_scene_node *node =
        wlr_scene_node_at(&server->scene->tree.node, lx, ly, &sx, &sy);
    for (struct wl_list *item = server->xsurfaces.next;
         item != &server->xsurfaces; item = item->next) {
        struct xsv_surface *surface = wl_container_of(item, surface, link);
        if (!surface->chrome_visible) {
            continue;
        }
        for (int index = CHROME_TOP; index <= CHROME_RIGHT; index++) {
            if (surface->chrome[index] != NULL) {
                wlr_scene_node_set_enabled(&surface->chrome[index]->node, true);
            }
        }
    }
    while (node != NULL) {
        if (node->data != NULL) {
            return node->data;
        }
        node = node->parent != NULL ? &node->parent->node : NULL;
    }
    return NULL;
}

static struct wlr_surface *native_surface_at(struct server *server, double lx,
                                             double ly, double *sx, double *sy) {
    struct wlr_scene_node *node =
        wlr_scene_node_at(&server->scene->tree.node, lx, ly, sx, sy);
    if (node == NULL || node->type != WLR_SCENE_NODE_BUFFER) {
        return NULL;
    }
    struct wlr_scene_buffer *scene_buffer = wlr_scene_buffer_from_node(node);
    struct wlr_scene_surface *scene_surface =
        wlr_scene_surface_try_from_buffer(scene_buffer);
    if (scene_surface == NULL) {
        return NULL;
    }
    struct wlr_scene_node *current = node;
    while (current != NULL) {
        if (current->data != NULL) {
            struct node_tag *tag = current->data;
            if (tag->kind != SURFACE_KIND_NATIVE) {
                return NULL;
            }
            return scene_surface->surface;
        }
        current = current->parent != NULL ? &current->parent->node : NULL;
    }
    return NULL;
}

/* Restore native pointer focus before an event is delivered after an X seat
 * handoff; the X activation path leaves the seat without a native pointer
 * focus, and a plain notify_button would otherwise be dropped. */
static void enter_native_pointer(struct server *server, double lx, double ly) {
    double sx = 0;
    double sy = 0;
    struct wlr_surface *surface = native_surface_at(server, lx, ly, &sx, &sy);
    if (surface != NULL) {
        wlr_seat_pointer_notify_enter(server->seat, surface, sx, sy);
    } else {
        wlr_seat_pointer_clear_focus(server->seat);
    }
}

/* Drop the pending native press record; the release it was waiting for no
 * longer belongs to a native receiver. */
static void clear_native_press(struct server *server) {
    server->native_press_active = false;
    server->native_press_toplevel = NULL;
    server->native_press_surface = NULL;
    server->native_press_serial = 0;
    server->native_press_button = 0;
}

/* Remember the native press whose release must reach wlroots, so a move
 * request is honored only for a live grab and every delivered press keeps a
 * matching release. */
static void note_native_button(struct server *server, struct node_tag *tag,
                               uint32_t serial,
                               const struct wlr_pointer_button_event *event) {
    if (event->state == WL_POINTER_BUTTON_STATE_PRESSED) {
        struct tiny_toplevel *toplevel = toplevel_from_tag(tag);
        server->native_press_active = toplevel != NULL;
        server->native_press_toplevel = toplevel;
        server->native_press_surface =
            toplevel != NULL ? toplevel->xdg_toplevel->base->surface : NULL;
        server->native_press_serial = toplevel != NULL ? serial : 0;
        server->native_press_button = event->button;
        return;
    }
    if (server->native_press_active &&
        server->native_press_button == event->button) {
        clear_native_press(server);
    }
}

/* Deliver the release that owns an earlier native press.  The release goes to
 * that surface even after an X seat handoff cleared pointer focus; when the
 * press's window is gone the seat still needs the release notification to
 * clear its pressed-button state, so focus is cleared first to keep the
 * balancing event away from whatever is now under the cursor. */
static void release_native_press(struct server *server, uint32_t time,
                                 uint32_t button) {
    if (!server->native_press_active ||
        server->native_press_button != button) {
        return;
    }
    if (server->native_press_surface != NULL) {
        if (server->seat->pointer_state.focused_surface !=
            server->native_press_surface) {
            wlr_seat_pointer_notify_enter(server->seat,
                                          server->native_press_surface, 0, 0);
        }
    } else if (server->seat->pointer_state.focused_surface != NULL) {
        wlr_seat_pointer_clear_focus(server->seat);
    }
    (void)wlr_seat_pointer_notify_button(
        server->seat, time, button, WL_POINTER_BUTTON_STATE_RELEASED);
    trace_json(server,
               "\"event\":\"native_press_release\",\"button\":%u,"
               "\"seat_buttons\":%zu",
               button, server->seat->pointer_state.button_count);
    clear_native_press(server);
}

/* --------------------------------------------------------------- cursor */

/* Chrome hit: returns the surface and its chrome part, or NULL when the point
 * is not on host-drawn window chrome. */
static struct xsv_surface *chrome_surface_at(struct server *server,
                                             struct node_tag *tag, int *part) {
    (void)server;
    if (tag == NULL || tag->kind != SURFACE_KIND_X_CHROME) {
        return NULL;
    }
    *part = tag->part;
    return tag->owner;
}

static void handle_cursor_motion(struct server *server,
                                 struct wlr_pointer *pointer, double lx,
                                 double ly, uint32_t time) {
    if (server->input_locked) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_MOTION, 0, 0, "locked");
        return;
    }
    if (server->resize_active) {
        /* The host owns this drag: no X pointer event is produced, the client
         * only sees the resulting ConfigureNotify (C-167). */
        host_resize_update(server, lx, ly);
        return;
    }
    if (server->move_toplevel != NULL) {
        /* Host interactive move: the client asked for it on a press, and the
         * pointer stays with the host until the button is released. */
        struct tiny_toplevel *toplevel = server->move_toplevel;
        wlr_scene_node_set_position(&toplevel->scene_tree->node,
                                    (int)(lx - server->move_grab_x),
                                    (int)(ly - server->move_grab_y));
        trace_json(server, "\"event\":\"native_move\",\"x\":%d,\"y\":%d",
                   toplevel->scene_tree->node.x, toplevel->scene_tree->node.y);
        return;
    }
    struct node_tag *tag = tag_at(server, lx, ly);
    if (tag != NULL && tag->kind == SURFACE_KIND_X) {
        if (!server->seat_active && !server->input_locked) {
            activate_seat(server, lx, ly);
            /* Activation dispatch may retire the surface the old tag named;
             * resolve the target again before dereferencing it. */
            tag = tag_at(server, lx, ly);
        }
        if (tag != NULL && tag->kind == SURFACE_KIND_X) {
            focus_x_surface(server, tag->owner);
            inject_pointer(server, pointer, XSV_INPUT_MOTION, 0, time);
            return;
        }
    }
    if (tag != NULL && tag->kind == SURFACE_KIND_X_CHROME) {
        /* Chrome belongs to the host: it neither activates the X seat nor
         * produces X pointer events (C-167). */
        wlr_cursor_set_xcursor(server->cursor, server->cursor_mgr, "default");
        return;
    }
    if (server->seat_active) {
        bool any_held = x_buttons_any(server->x_buttons_held);
        struct host_input_source *source;
        wl_list_for_each(source, &server->input_sources, link) {
            if (source->role == HOST_INPUT_ROLE_POINTER &&
                input_buttons_any(source->buttons_held)) {
                any_held = true;
                break;
            }
        }
        if (!any_held && tag != NULL &&
            tag->kind == SURFACE_KIND_NATIVE) {
            /* No button held: hand the seat back to the native scene. */
            deactivate_seat(server);
        } else {
            /* An active grab keeps pointer motion with X even after the
             * pointer leaves the X subtree (AC-17); without a grab the X
             * subtree simply has no hit and X still owns the seat. */
            inject_pointer(server, pointer, XSV_INPUT_MOTION, 0, time);
            return;
        }
    }
    double sx = 0;
    double sy = 0;
    struct wlr_surface *surface = native_surface_at(server, lx, ly, &sx, &sy);
    if (surface != NULL) {
        wlr_seat_pointer_notify_enter(server->seat, surface, sx, sy);
        wlr_seat_pointer_notify_motion(server->seat, time, sx, sy);
    } else {
        wlr_seat_pointer_clear_focus(server->seat);
        wlr_cursor_set_xcursor(server->cursor, server->cursor_mgr, "default");
    }
}

static void server_cursor_motion(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, cursor_motion);
    struct wlr_pointer_motion_event *event = data;
    wlr_cursor_move(server->cursor, &event->pointer->base, event->delta_x,
                    event->delta_y);
    handle_cursor_motion(server, event->pointer, server->cursor->x,
                         server->cursor->y, event->time_msec);
}

static void server_cursor_motion_absolute(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, cursor_motion_absolute);
    struct wlr_pointer_motion_absolute_event *event = data;
    wlr_cursor_warp_absolute(server->cursor, &event->pointer->base, event->x, event->y);
    handle_cursor_motion(server, event->pointer, server->cursor->x,
                         server->cursor->y, event->time_msec);
}

/* Host chrome press: the left-resize control starts a host drag, the close
 * control routes WM_DELETE_WINDOW, and the decorative strips take no input.
 * None of it reaches the X seat (C-167). */
static void handle_chrome_press(struct server *server, struct xsv_surface *surface,
                                int part, double lx, double ly) {
    if (part == CHROME_PART_CLOSE) {
        host_close_window(server, surface);
        return;
    }
    if (part == CHROME_PART_RESIZE) {
        host_resize_begin(server, surface, lx, ly);
    }
}

/* The X seat can lose its last surface while a button is in flight: deliver
 * the event to the native scene instead of recording it as held.  Without a
 * native surface under the cursor there is no receiver, so record that and
 * drop the event instead of claiming a native route. */
static void deliver_native_button(struct server *server,
                                  const struct wlr_pointer_button_event *event) {
    double sx = 0;
    double sy = 0;
    struct node_tag *tag = tag_at(server, server->cursor->x, server->cursor->y);
    uint32_t action = event->state == WL_POINTER_BUTTON_STATE_PRESSED ? 2 : 3;
    struct wlr_surface *surface =
        native_surface_at(server, server->cursor->x, server->cursor->y, &sx, &sy);
    if (surface == NULL) {
        trace_json(server,
                   "\"event\":\"route\",\"kind\":\"pointer\",\"to\":\"none\","
                   "\"action\":%u,\"x\":%d,\"y\":%d,\"button\":%u",
                   action, (int)server->cursor->x, (int)server->cursor->y,
                   event->button);
        return;
    }
    wlr_seat_pointer_notify_enter(server->seat, surface, sx, sy);
    uint32_t serial = wlr_seat_pointer_notify_button(
        server->seat, event->time_msec, event->button, event->state);
    note_native_button(server, tag, serial, event);
    if (event->state == WL_POINTER_BUTTON_STATE_PRESSED && tag != NULL) {
        focus_toplevel(toplevel_from_tag(tag));
    }
    trace_json(server,
               "\"event\":\"route\",\"kind\":\"pointer\",\"to\":\"native\","
               "\"action\":%u,\"x\":%d,\"y\":%d,\"button\":%u",
               action, (int)server->cursor->x, (int)server->cursor->y,
               event->button);
}

static void server_cursor_button(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, cursor_button);
    struct wlr_pointer_button_event *event = data;
    if (server->move_toplevel != NULL) {
        /* A move grab owns the pointer until its initiating button releases,
         * wherever the pointer is (including over X chrome).  Every button
         * event still reaches wlroots so its pressed state stays balanced. */
        if (event->state == WL_POINTER_BUTTON_STATE_RELEASED &&
            event->button == server->move_button) {
            if (server->native_press_active) {
                release_native_press(server, event->time_msec, event->button);
            } else {
                (void)wlr_seat_pointer_notify_button(server->seat,
                                                     event->time_msec,
                                                     event->button,
                                                     event->state);
            }
            trace_json(server,
                       "\"event\":\"native_move_end\",\"x\":%d,\"y\":%d",
                       server->move_toplevel->scene_tree->node.x,
                       server->move_toplevel->scene_tree->node.y);
            server->move_toplevel = NULL;
            server->move_serial = 0;
        } else {
            (void)wlr_seat_pointer_notify_button(server->seat, event->time_msec,
                                                 event->button, event->state);
        }
        return;
    }
    if (event->state == WL_POINTER_BUTTON_STATE_PRESSED &&
        server->native_press_active &&
        server->native_press_button == event->button) {
        /* A fresh press owns the button again; a press whose window vanished
         * cannot own the release of this new click. */
        clear_native_press(server);
    }
    if (server->native_press_active &&
        event->state == WL_POINTER_BUTTON_STATE_RELEASED &&
        event->button == server->native_press_button) {
        /* Consume the release before chrome/X routing: the press already
         * reached wlroots and its receiver keeps the matching release. */
        release_native_press(server, event->time_msec, event->button);
        return;
    }
    struct host_input_source *pointer_source =
        host_input_source_by_pointer(server, event->pointer);
    if (server->input_locked) {
        bool orphaned_release =
            pointer_source != NULL &&
            event->state == WL_POINTER_BUTTON_STATE_RELEASED &&
            input_button_has(pointer_source->buttons_orphaned, event->button);
        if (pointer_source != NULL) {
            if (event->state == WL_POINTER_BUTTON_STATE_PRESSED) {
                input_button_put(pointer_source->buttons_orphaned,
                                 event->button, true);
            } else if (orphaned_release) {
                input_button_put(pointer_source->buttons_orphaned,
                                 event->button, false);
            }
        }
        host_input_trace_drop(
            server,
            event->state == WL_POINTER_BUTTON_STATE_PRESSED
                ? XSV_HOST_INPUT_KIND_BUTTON_PRESS
                : XSV_HOST_INPUT_KIND_BUTTON_RELEASE,
            pointer_source != NULL ? pointer_source->grant_id : 0,
            event->button, orphaned_release ? "orphaned" : "locked");
        return;
    }
    struct node_tag *tag = tag_at(server, server->cursor->x, server->cursor->y);
    int part = 0;
    struct xsv_surface *chrome = chrome_surface_at(server, tag, &part);
    if (chrome != NULL) {
        if (event->state == WL_POINTER_BUTTON_STATE_PRESSED && event->button == 1) {
            handle_chrome_press(server, chrome, part, server->cursor->x,
                                server->cursor->y);
        } else if (event->state == WL_POINTER_BUTTON_STATE_RELEASED) {
            host_resize_end(server);
        }
        return;
    }
    if (server->resize_active) {
        /* A press or release during the host drag stays with the host. */
        if (event->state == WL_POINTER_BUTTON_STATE_RELEASED) {
            host_resize_end(server);
        }
        return;
    }
    uint32_t button = event->button;
    if (server->host_input_enabled) {
        if (event->state == WL_POINTER_BUTTON_STATE_PRESSED) {
            if (pointer_source != NULL) {
                input_button_put(pointer_source->buttons_orphaned, button,
                                 false);
            }
        } else if (pointer_source != NULL &&
                   input_button_has(pointer_source->buttons_orphaned, button)) {
            input_button_put(pointer_source->buttons_orphaned, button, false);
            host_input_trace_drop(server, XSV_HOST_INPUT_KIND_BUTTON_RELEASE,
                                  pointer_source->grant_id, button, "orphaned");
            trace_json(server,
                       "\"event\":\"route\",\"kind\":\"pointer\",\"to\":\"none\",\"action\":3,"
                       "\"x\":%d,\"y\":%d,\"button\":%u",
                       (int)server->cursor->x, (int)server->cursor->y,
                       event->button);
            return;
        }
        if ((tag != NULL && tag->kind == SURFACE_KIND_X) ||
            server->seat_active) {
            if (!server->seat_active && !server->input_locked) {
                activate_seat(server, server->cursor->x, server->cursor->y);
                tag = tag_at(server, server->cursor->x, server->cursor->y);
                pointer_source =
                    host_input_source_by_pointer(server, event->pointer);
            }
            if (tag != NULL && tag->kind == SURFACE_KIND_X) {
                focus_x_surface(server, tag->owner);
                xsv_pump(server);
            }
            if (!server->seat_active) {
                deliver_native_button(server, event);
                return;
            }
            xsv_status injected = host_input_submit_pointer(
                server, pointer_source,
                event->state == WL_POINTER_BUTTON_STATE_PRESSED
                    ? XSV_HOST_INPUT_KIND_BUTTON_PRESS
                    : XSV_HOST_INPUT_KIND_BUTTON_RELEASE,
                button, event->time_msec);
            if (!server->seat_active) {
                if (injected == XSV_OK) {
                    if (pointer_source != NULL) {
                        input_button_put(
                            pointer_source->buttons_orphaned, button,
                            event->state == WL_POINTER_BUTTON_STATE_PRESSED);
                    }
                    return;
                }
                deliver_native_button(server, event);
                return;
            }
            return;
        }
    } else {
        if (event->state == WL_POINTER_BUTTON_STATE_PRESSED) {
            /* A fresh press owns the button again. */
            x_buttons_put(server->x_buttons_orphaned, button, false);
        } else if (x_buttons_has(server->x_buttons_orphaned, button)) {
            /* The press reached X before the seat retired; keep the release with
             * that receiver instead of handing it to the native scene. */
            x_buttons_put(server->x_buttons_orphaned, button, false);
            trace_json(server,
                       "\"event\":\"route\",\"kind\":\"pointer\",\"to\":\"none\",\"action\":3,"
                       "\"x\":%d,\"y\":%d,\"button\":%u",
                       (int)server->cursor->x, (int)server->cursor->y,
                       event->button);
            return;
        }
        if ((tag != NULL && tag->kind == SURFACE_KIND_X) ||
            server->seat_active) {
            if (!server->seat_active) {
                activate_seat(server, server->cursor->x, server->cursor->y);
                tag = tag_at(server, server->cursor->x, server->cursor->y);
            }
            if (tag != NULL && tag->kind == SURFACE_KIND_X) {
                focus_x_surface(server, tag->owner);
                /* DESTROY/HIDE produced by the focus requests may still be in
                 * the event queue; drain it before deciding the route. */
                xsv_pump(server);
            }
            if (!server->seat_active) {
                /* The focus roundtrip retired the X target. */
                deliver_native_button(server, event);
                return;
            }
            xsv_status injected = inject_pointer(
                server, event->pointer,
                event->state == WL_POINTER_BUTTON_STATE_PRESSED
                            ? XSV_INPUT_BUTTON_PRESS
                            : XSV_INPUT_BUTTON_RELEASE,
                event->button, event->time_msec);
            if (!server->seat_active) {
                if (injected == XSV_OK) {
                    /* embed applies the input before the retire, so X already
                     * received this event; keep it with that receiver. */
                    x_buttons_put(server->x_buttons_orphaned, button,
                                  event->state == WL_POINTER_BUTTON_STATE_PRESSED);
                    return;
                }
                /* The injection was refused and the X target retired: nothing
                 * reached X, so this event belongs to the native scene. */
                deliver_native_button(server, event);
                return;
            }
            if (injected == XSV_OK) {
                x_buttons_put(server->x_buttons_held, button,
                              event->state == WL_POINTER_BUTTON_STATE_PRESSED);
            }
            return;
        }
    }
    if (server->seat->pointer_state.focused_surface == NULL) {
        /* A handoff from the X seat clears the native pointer focus; restore
         * the surface under the cursor so this button has a receiver. */
        enter_native_pointer(server, server->cursor->x, server->cursor->y);
    }
    uint32_t serial = wlr_seat_pointer_notify_button(
        server->seat, event->time_msec, event->button, event->state);
    note_native_button(server, tag, serial, event);
    if (event->state == WL_POINTER_BUTTON_STATE_PRESSED && tag != NULL) {
        focus_toplevel(toplevel_from_tag(tag));
    }
}

static void server_cursor_axis(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, cursor_axis);
    struct wlr_pointer_axis_event *event = data;
    if (server->input_locked) {
        host_input_trace_drop(server, XSV_HOST_INPUT_KIND_SCROLL, 0, 0, "locked");
        return;
    }
    if (server->host_input_enabled) {
        if (server->seat_active) {
            struct host_input_source *source =
                host_input_source_by_pointer(server, event->pointer);
            uint32_t axis = 0;
            if (event->orientation == WL_POINTER_AXIS_VERTICAL_SCROLL) {
                axis = 2;
            } else if (event->orientation == WL_POINTER_AXIS_HORIZONTAL_SCROLL) {
                axis = 3;
            }
            if (axis == 0) {
                host_input_trace_drop(server, XSV_HOST_INPUT_KIND_SCROLL, 0, 0,
                                      "unsupported_axis");
                return;
            }
            double ticks =
                host_input_axis_ticks(event->delta, event->delta_discrete);
            int64_t delta = host_input_quantize_ticks(ticks);
            if (delta == 0) {
                host_input_trace_drop(server, XSV_HOST_INPUT_KIND_SCROLL, 0, axis,
                                      "zero_delta");
                return;
            }
            (void)host_input_submit_scroll(server, source, axis, delta,
                                           event->time_msec);
            return;
        }
        wlr_seat_pointer_notify_axis(server->seat, event->time_msec,
                                     event->orientation, event->delta,
                                     event->delta_discrete, event->source,
                                     event->relative_direction);
        return;
    }
    if (server->seat_active) {
        return; /* X11 subset has no axis events */
    }
    wlr_seat_pointer_notify_axis(server->seat, event->time_msec, event->orientation,
                                 event->delta, event->delta_discrete, event->source,
                                 event->relative_direction);
}

static void server_cursor_frame(struct wl_listener *listener, void *data) {
    (void)data;
    struct server *server = wl_container_of(listener, server, cursor_frame);
    wlr_seat_pointer_notify_frame(server->seat);
}

/* ------------------------------------------------------------- keyboard */

static bool handle_shortcut(struct server *server, xkb_keysym_t sym) {
    switch (sym) {
    case XKB_KEY_Escape:
        server->terminating = true;
        wl_display_terminate(server->wl_display);
        break;
    case XKB_KEY_F1: {
        /* Move native focus to the next native toplevel. */
        if (wl_list_length(&server->toplevels) < 2) {
            break;
        }
        struct tiny_toplevel *next =
            wl_container_of(server->toplevels.prev, next, link);
        if (server->seat_active) {
            deactivate_seat(server);
        }
        focus_toplevel(next);
        break;
    }
    default:
        return false;
    }
    trace_json(server,
               "\"event\":\"shortcut\",\"sym\":\"%s\",\"routed\":\"compositor\"",
               sym == XKB_KEY_Escape ? "Escape" : "F1");
    return true;
}

static void keyboard_handle_modifiers(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_keyboard *keyboard = wl_container_of(listener, keyboard, modifiers);
    struct server *server = keyboard->server;
    wlr_seat_set_keyboard(server->seat, keyboard->wlr_keyboard);
    host_input_sync_xkb_group(server, keyboard);
    if (!server->seat_active && !server->input_locked) {
        wlr_seat_keyboard_notify_modifiers(server->seat,
                                           &keyboard->wlr_keyboard->modifiers);
    }
}

static void keyboard_handle_keymap(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_keyboard *keyboard =
        wl_container_of(listener, keyboard, keymap);
    struct server *server = keyboard->server;
    if (server->host_input_enabled &&
        keyboard->wlr_keyboard->keymap != NULL &&
        keyboard->wlr_keyboard->keymap != server->host_input_last_keymap) {
        server->host_input_last_keymap = keyboard->wlr_keyboard->keymap;
        host_input_host_keymap_changed(server, keyboard);
    }
}

static void keyboard_handle_key(struct wl_listener *listener, void *data) {
    struct tiny_keyboard *keyboard = wl_container_of(listener, keyboard, key);
    struct server *server = keyboard->server;
    struct wlr_keyboard_key_event *event = data;
    uint32_t keycode = event->keycode + 8;
    bool pressed = event->state == WL_KEYBOARD_KEY_STATE_PRESSED;
    if (server->host_input_enabled) {
        if (input_key_has(keyboard->source.keys_orphaned, keycode)) {
            if (!pressed) {
                input_key_put(keyboard->source.keys_orphaned, keycode, false);
            }
            host_input_trace_drop(
                server, pressed ? XSV_HOST_INPUT_KIND_KEY_PRESS
                                : XSV_HOST_INPUT_KIND_KEY_RELEASE,
                keyboard->source.grant_id, keycode, "orphaned");
            return;
        }
        if (server->input_locked) {
            if (pressed) {
                input_key_put(keyboard->source.keys_orphaned, keycode, true);
            }
            host_input_trace_drop(
                server, pressed ? XSV_HOST_INPUT_KIND_KEY_PRESS
                                : XSV_HOST_INPUT_KIND_KEY_RELEASE,
                keyboard->source.grant_id, keycode, "locked");
            return;
        }
    }
    const xkb_keysym_t *syms = NULL;
    int nsyms = keyboard->wlr_keyboard->xkb_state != NULL
                    ? xkb_state_key_get_syms(keyboard->wlr_keyboard->xkb_state,
                                             keycode, &syms)
                    : 0;
    uint32_t modifiers = wlr_keyboard_get_modifiers(keyboard->wlr_keyboard);
    bool handled = false;
    if (!server->input_locked && (modifiers & WLR_MODIFIER_ALT) != 0 &&
        pressed) {
        for (int i = 0; i < nsyms; i++) {
            if (handle_shortcut(server, syms[i])) {
                handled = true;
            }
        }
    }
    if (handled) {
        if (pressed &&
            server->consumed_shortcut_key_count <
                sizeof(server->consumed_shortcut_keys) /
                    sizeof(server->consumed_shortcut_keys[0])) {
            server->consumed_shortcut_keys[server->consumed_shortcut_key_count++] =
                keycode;
        }
        return;
    }
    if (!pressed) {
        /* A consumed shortcut chord releases nothing into X11 either. */
        for (size_t i = 0; i < server->consumed_shortcut_key_count; i++) {
            if (server->consumed_shortcut_keys[i] == keycode) {
                server->consumed_shortcut_keys[i] =
                    server->consumed_shortcut_keys[--server->consumed_shortcut_key_count];
                return;
            }
        }
    }
    if (server->seat_active) {
        if (server->host_input_enabled) {
            (void)host_input_submit_key(server, &keyboard->source, keycode,
                                        pressed, event->time_msec);
        } else {
            inject_key(server, keycode, pressed, event->time_msec);
        }
        return;
    }
    if (server->input_locked) {
        return;
    }
    wlr_seat_set_keyboard(server->seat, keyboard->wlr_keyboard);
    wlr_seat_keyboard_notify_key(server->seat, event->time_msec, event->keycode,
                                 event->state);
    trace_json(server,
               "\"event\":\"route\",\"kind\":\"key\",\"to\":\"native\","
               "\"keycode\":%u,\"state\":\"%s\"",
               keycode, pressed ? "press" : "release");
}

static void update_seat_capabilities(struct server *server) {
    uint32_t caps = WL_SEAT_CAPABILITY_POINTER;
    if (!wl_list_empty(&server->keyboards)) {
        caps |= WL_SEAT_CAPABILITY_KEYBOARD;
    }
    wlr_seat_set_capabilities(server->seat, caps);
}

static void keyboard_handle_destroy(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_keyboard *keyboard = wl_container_of(listener, keyboard, destroy);
    struct server *server = keyboard->server;
    if (server->host_input_enabled &&
        keyboard->source.grant_id != 0) {
        (void)host_input_revoke_source(server, &keyboard->source);
    }
    host_input_source_destroy(&keyboard->source);
    wl_list_remove(&keyboard->modifiers.link);
    wl_list_remove(&keyboard->key.link);
    wl_list_remove(&keyboard->keymap.link);
    wl_list_remove(&keyboard->destroy.link);
    wl_list_remove(&keyboard->link);
    free(keyboard);
    update_seat_capabilities(server);
}

static void add_keyboard(struct server *server, struct wlr_keyboard *wlr_keyboard) {
    struct tiny_keyboard *keyboard = calloc(1, sizeof(*keyboard));
    if (keyboard == NULL) {
        return;
    }
    keyboard->server = server;
    keyboard->wlr_keyboard = wlr_keyboard;
    keyboard->last_layout_group = wlr_keyboard->modifiers.group;
    host_input_source_init(&keyboard->source, server, HOST_INPUT_ROLE_KEYBOARD);
    keyboard->modifiers.notify = keyboard_handle_modifiers;
    wl_signal_add(&wlr_keyboard->events.modifiers, &keyboard->modifiers);
    keyboard->key.notify = keyboard_handle_key;
    wl_signal_add(&wlr_keyboard->events.key, &keyboard->key);
    keyboard->keymap.notify = keyboard_handle_keymap;
    wl_signal_add(&wlr_keyboard->events.keymap, &keyboard->keymap);
    keyboard->destroy.notify = keyboard_handle_destroy;
    wl_signal_add(&wlr_keyboard->base.events.destroy, &keyboard->destroy);
    wlr_seat_set_keyboard(server->seat, wlr_keyboard);
    wl_list_insert(&server->keyboards, &keyboard->link);
    if (server->host_input_enabled && wlr_keyboard->keymap != NULL &&
        wlr_keyboard->keymap != server->host_input_last_keymap) {
        server->host_input_last_keymap = wlr_keyboard->keymap;
        host_input_host_keymap_changed(server, keyboard);
    }
    update_seat_capabilities(server);
    /* A keyboard that appears after a native surface was focused must enter
     * that surface, unless X currently owns the seat. */
    if (!server->seat_active && server->focused_native != NULL) {
        focus_native(server, server->focused_native);
    }
}

static void server_new_keyboard(struct server *server, struct wlr_input_device *device) {
    struct wlr_keyboard *wlr_keyboard = wlr_keyboard_from_input_device(device);
    struct xkb_context *context = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    struct xkb_keymap *keymap =
        xkb_keymap_new_from_names(context, NULL, XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (keymap != NULL) {
        wlr_keyboard_set_keymap(wlr_keyboard, keymap);
        xkb_keymap_unref(keymap);
    }
    xkb_context_unref(context);
    wlr_keyboard_set_repeat_info(wlr_keyboard, 25, 600);
    add_keyboard(server, wlr_keyboard);
}

static void handle_new_virtual_keyboard(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, new_virtual_keyboard);
    struct wlr_virtual_keyboard_v1 *virtual_keyboard = data;
    add_keyboard(server, &virtual_keyboard->keyboard);
}

static void handle_new_virtual_pointer(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, new_virtual_pointer);
    struct wlr_virtual_pointer_v1_new_pointer_event *event = data;
    wlr_cursor_attach_input_device(server->cursor,
                                   &event->new_pointer->pointer.base);
    add_pointer_source(server, &event->new_pointer->pointer);
}

static void server_new_input(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, new_input);
    struct wlr_input_device *device = data;
    switch (device->type) {
    case WLR_INPUT_DEVICE_KEYBOARD:
        server_new_keyboard(server, device);
        break;
    case WLR_INPUT_DEVICE_POINTER:
        wlr_cursor_attach_input_device(server->cursor, device);
        add_pointer_source(server, wlr_pointer_from_input_device(device));
        break;
    case WLR_INPUT_DEVICE_TOUCH:
        wlr_cursor_attach_input_device(server->cursor, device);
        add_touch_source(server, wlr_touch_from_input_device(device));
        break;
    default:
        break;
    }
    update_seat_capabilities(server);
}

static void seat_request_cursor(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, request_cursor);
    struct wlr_seat_pointer_request_set_cursor_event *event = data;
    if (server->seat->pointer_state.focused_client == event->seat_client) {
        wlr_cursor_set_surface(server->cursor, event->surface, event->hotspot_x,
                               event->hotspot_y);
    }
}

static void seat_pointer_focus_change(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, pointer_focus_change);
    struct wlr_seat_pointer_focus_change_event *event = data;
    if (event->new_surface == NULL) {
        wlr_cursor_set_xcursor(server->cursor, server->cursor_mgr, "default");
    }
}

/* ---------------------------------------------------------------- output */

static void write_ppm(struct wlr_buffer *buffer, const char *path) {
    void *data = NULL;
    uint32_t format = 0;
    size_t stride = 0;
    if (!wlr_buffer_begin_data_ptr_access(buffer, WLR_BUFFER_DATA_PTR_ACCESS_READ,
                                          &data, &format, &stride)) {
        return;
    }
    FILE *file = fopen(path, "wb");
    if (file != NULL) {
        fprintf(file, "P6\n%d %d\n255\n", buffer->width, buffer->height);
        for (int y = 0; y < buffer->height; y++) {
            const uint8_t *row = (const uint8_t *)data + (size_t)y * stride;
            for (int x = 0; x < buffer->width; x++) {
                uint8_t rgb[3] = {row[x * 4 + 2], row[x * 4 + 1], row[x * 4 + 0]};
                fwrite(rgb, 1, sizeof(rgb), file);
            }
        }
        fclose(file);
    }
    wlr_buffer_end_data_ptr_access(buffer);
}

static void capture_frame(struct server *server, struct wlr_scene_output *scene_output) {
    struct wlr_output *output = scene_output->output;
    if (server->capture_swapchain == NULL || server->capture_width != output->width ||
        server->capture_height != output->height) {
        if (server->capture_swapchain != NULL) {
            wlr_swapchain_destroy(server->capture_swapchain);
            server->capture_swapchain = NULL;
        }
        const struct wlr_drm_format_set *formats =
            wlr_output_get_primary_formats(output, WLR_BUFFER_CAP_DATA_PTR);
        const struct wlr_drm_format *format = NULL;
        if (formats != NULL) {
            format = wlr_drm_format_set_get(formats, output->render_format);
        }
        if (format == NULL) {
            const struct wlr_drm_format_set *texture_formats =
                wlr_renderer_get_texture_formats(server->renderer,
                                                 WLR_BUFFER_CAP_DATA_PTR);
            if (texture_formats != NULL) {
                format = wlr_drm_format_set_get(texture_formats, DRM_FORMAT_XRGB8888);
            }
        }
        if (format == NULL) {
            trace_json(server, "\"event\":\"capture_error\",\"reason\":\"no_format\"");
            return;
        }
        server->capture_swapchain = wlr_swapchain_create(
            server->allocator, output->width, output->height, format);
        if (server->capture_swapchain == NULL) {
            trace_json(server, "\"event\":\"capture_error\",\"reason\":\"no_swapchain\"");
            return;
        }
        server->capture_width = output->width;
        server->capture_height = output->height;
    }
    struct wlr_output_state state;
    wlr_output_state_init(&state);
    struct wlr_scene_output_state_options options = {
        .swapchain = server->capture_swapchain,
    };
    if (!wlr_scene_output_build_state(scene_output, &state, &options) ||
        state.buffer == NULL) {
        wlr_output_state_finish(&state);
        trace_json(server, "\"event\":\"capture_error\",\"reason\":\"build_state\"");
        return;
    }
    char path[600];
    snprintf(path, sizeof(path), "%s/frame-%d.ppm", server->capture_dir,
             ++server->capture_seq);
    write_ppm(state.buffer, path);
    wlr_output_state_finish(&state);
    size_t surfaces = 0;
    for (struct wl_list *item = server->xsurfaces.next;
         item != &server->xsurfaces; item = item->next) {
        surfaces++;
    }
    trace_json(server,
               "\"event\":\"capture\",\"path\":\"%s\",\"width\":%d,\"height\":%d,"
               "\"x_surfaces\":%zu,\"seat_active\":%s",
               path, output->width, output->height, surfaces,
               server->seat_active ? "true" : "false");
    trace_stack_order(server);
}

static int handle_sigterm(int signal_number, void *data) {
    (void)signal_number;
    struct server *server = data;
    server->terminating = true;
    wl_display_terminate(server->wl_display);
    return 0;
}

static int handle_sigusr1(int signal_number, void *data) {
    (void)signal_number;
    struct server *server = data;
    if (server->capture_dir[0] == '\0') {
        return 0;
    }
    /* Capture on the next frame so it reflects the current scene. */
    for (struct wl_list *item = server->outputs.next; item != &server->outputs;
         item = item->next) {
        struct tiny_output *output = wl_container_of(item, output, link);
        struct wlr_scene_output *scene_output =
            wlr_scene_get_scene_output(server->scene, output->wlr_output);
        if (scene_output != NULL) {
            capture_frame(server, scene_output);
            break;
        }
    }
    return 0;
}

/* Stop the host-owned settings client on request.  Closing its connection is
 * the owner exit whose ordinary cleanup C-163 defines; the session and the
 * window-operations client stay alive. */
static int handle_sigusr2(int signal_number, void *data) {
    (void)signal_number;
    struct server *server = data;
    if (server->xsettings == NULL) {
        return 0;
    }
    host_xsettings_close(server->xsettings);
    server->xsettings = NULL;
    xsv_pump(server);
    trace_json(server, "\"event\":\"host_xsettings\",\"status\":\"STOPPED\"");
    return 0;
}

static void output_frame(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_output *output = wl_container_of(listener, output, frame);
    struct server *server = output->server;
    struct wlr_scene_output *scene_output =
        wlr_scene_get_scene_output(server->scene, output->wlr_output);
    if (scene_output == NULL) {
        return;
    }
    wlr_scene_output_commit(scene_output, NULL);
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    wlr_scene_output_send_frame_done(scene_output, &now);
}

static void output_request_state(struct wl_listener *listener, void *data) {
    struct tiny_output *output = wl_container_of(listener, output, request_state);
    const struct wlr_output_event_request_state *event = data;
    wlr_output_commit_state(output->wlr_output, event->state);
}

static void output_destroy(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_output *output = wl_container_of(listener, output, destroy);
    wl_list_remove(&output->frame.link);
    wl_list_remove(&output->request_state.link);
    wl_list_remove(&output->destroy.link);
    wl_list_remove(&output->link);
    free(output);
}

static void server_new_output(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, new_output);
    struct wlr_output *wlr_output = data;
    wlr_output_init_render(wlr_output, server->allocator, server->renderer);
    struct wlr_output_state state;
    wlr_output_state_init(&state);
    wlr_output_state_set_enabled(&state, true);
    struct wlr_output_mode *mode = wlr_output_preferred_mode(wlr_output);
    if (mode != NULL) {
        wlr_output_state_set_mode(&state, mode);
    } else {
        wlr_output_state_set_custom_mode(&state, server->output_width,
                                         server->output_height, 0);
    }
    wlr_output_commit_state(wlr_output, &state);
    wlr_output_state_finish(&state);

    struct tiny_output *output = calloc(1, sizeof(*output));
    if (output == NULL) {
        return;
    }
    output->wlr_output = wlr_output;
    output->server = server;
    output->frame.notify = output_frame;
    wl_signal_add(&wlr_output->events.frame, &output->frame);
    output->request_state.notify = output_request_state;
    wl_signal_add(&wlr_output->events.request_state, &output->request_state);
    output->destroy.notify = output_destroy;
    wl_signal_add(&wlr_output->events.destroy, &output->destroy);
    wl_list_insert(&server->outputs, &output->link);
    struct wlr_output_layout_output *layout_output =
        wlr_output_layout_add_auto(server->output_layout, wlr_output);
    struct wlr_scene_output *scene_output =
        wlr_scene_output_create(server->scene, wlr_output);
    wlr_scene_output_layout_add_output(server->scene_layout, layout_output,
                                       scene_output);
    trace_json(server, "\"event\":\"output\",\"width\":%d,\"height\":%d",
               wlr_output->width, wlr_output->height);
}

/* --------------------------------------------------------------- xdg shell */

static void xdg_toplevel_map(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_toplevel *toplevel = wl_container_of(listener, toplevel, map);
    wl_list_insert(&toplevel->server->toplevels, &toplevel->link);
    /* Fixed placement keeps the example deterministic for the UAT. */
    wlr_scene_node_set_position(&toplevel->scene_tree->node,
                                toplevel->server->native_x,
                                toplevel->server->native_y);
    focus_toplevel(toplevel);
    trace_json(toplevel->server, "\"event\":\"native_map\"");
}


/* A disappearing toplevel cannot own a pointer grab; cancel the move and drop
 * its move ownership, but keep the pending press so its release stays with
 * the native receiver instead of being routed to X or chrome. */
static void forget_native_grab(struct server *server,
                               struct tiny_toplevel *toplevel) {
    if (server->move_toplevel == toplevel) {
        trace_json(server, "\"event\":\"native_move_cancel\"");
        server->move_toplevel = NULL;
        server->move_serial = 0;
    }
    if (server->native_press_toplevel == toplevel) {
        /* The press already reached wlroots: keep the pending release record so
         * the release is consumed by the native receiver instead of becoming an
         * unmatched X event, but forget the destroyed surface. */
        server->native_press_toplevel = NULL;
        server->native_press_surface = NULL;
        server->native_press_serial = 0;
    }
}
static void xdg_toplevel_unmap(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_toplevel *toplevel = wl_container_of(listener, toplevel, unmap);
    forget_native_grab(toplevel->server, toplevel);
    wl_list_remove(&toplevel->link);
    if (toplevel->server->focused_native == toplevel) {
        toplevel->server->focused_native = NULL;
    }
    trace_json(toplevel->server, "\"event\":\"native_unmap\"");
}

static void xdg_toplevel_commit(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_toplevel *toplevel = wl_container_of(listener, toplevel, commit);
    if (toplevel->xdg_toplevel->base->initial_commit) {
        wlr_xdg_toplevel_set_size(toplevel->xdg_toplevel, 0, 0);
    }
}

static void xdg_toplevel_destroy(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_toplevel *toplevel = wl_container_of(listener, toplevel, destroy);
    wl_list_remove(&toplevel->map.link);
    wl_list_remove(&toplevel->unmap.link);
    wl_list_remove(&toplevel->commit.link);
    wl_list_remove(&toplevel->destroy.link);
    wl_list_remove(&toplevel->request_move.link);
    wl_list_remove(&toplevel->request_resize.link);
    wl_list_remove(&toplevel->request_maximize.link);
    wl_list_remove(&toplevel->request_fullscreen.link);
    forget_native_grab(toplevel->server, toplevel);
    free(toplevel);
}

static void xdg_toplevel_request_move(struct wl_listener *listener, void *data) {
    struct tiny_toplevel *toplevel = wl_container_of(listener, toplevel, request_move);
    struct server *server = toplevel->server;
    const struct wlr_xdg_toplevel_move_event *event = data;
    const char *reason = NULL;
    if (server->seat_active) {
        reason = "x_seat";
    } else if (server->resize_active || server->move_toplevel != NULL) {
        reason = "busy";
    } else if (event == NULL || event->seat == NULL ||
               event->seat->seat != server->seat) {
        reason = "seat";
    } else if (!server->native_press_active || event->serial == 0 ||
               event->serial != server->native_press_serial) {
        reason = "serial";
    } else if (server->native_press_toplevel != toplevel ||
               server->native_press_button != 1) {
        reason = "target";
    } else if (server->seat->pointer_state.focused_surface !=
               toplevel->xdg_toplevel->base->surface) {
        reason = "focus";
    }
    if (reason != NULL) {
        trace_json(server,
                   "\"event\":\"native_move_rejected\",\"reason\":\"%s\","
                   "\"serial\":%u",
                   reason, event != NULL ? event->serial : 0);
        return;
    }
    server->move_toplevel = toplevel;
    server->move_serial = event->serial;
    server->move_button = server->native_press_button;
    server->move_grab_x = server->cursor->x - toplevel->scene_tree->node.x;
    server->move_grab_y = server->cursor->y - toplevel->scene_tree->node.y;
    wlr_scene_node_raise_to_top(&toplevel->scene_tree->node);
    trace_json(server, "\"event\":\"native_move_begin\",\"x\":%d,\"y\":%d",
               toplevel->scene_tree->node.x, toplevel->scene_tree->node.y);
}

static void xdg_toplevel_request_resize(struct wl_listener *listener, void *data) {
    (void)listener;
    (void)data;
}

static void xdg_toplevel_request_maximize(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_toplevel *toplevel =
        wl_container_of(listener, toplevel, request_maximize);
    if (toplevel->xdg_toplevel->base->initialized) {
        wlr_xdg_surface_schedule_configure(toplevel->xdg_toplevel->base);
    }
}

static void xdg_toplevel_request_fullscreen(struct wl_listener *listener, void *data) {
    (void)data;
    struct tiny_toplevel *toplevel =
        wl_container_of(listener, toplevel, request_fullscreen);
    if (toplevel->xdg_toplevel->base->initialized) {
        wlr_xdg_surface_schedule_configure(toplevel->xdg_toplevel->base);
    }
}

static void server_new_xdg_toplevel(struct wl_listener *listener, void *data) {
    struct server *server = wl_container_of(listener, server, new_xdg_toplevel);
    struct wlr_xdg_toplevel *xdg_toplevel = data;
    struct tiny_toplevel *toplevel = calloc(1, sizeof(*toplevel));
    if (toplevel == NULL) {
        return;
    }
    toplevel->server = server;
    toplevel->xdg_toplevel = xdg_toplevel;
    toplevel->scene_tree =
        wlr_scene_xdg_surface_create(&server->scene->tree, xdg_toplevel->base);
    toplevel->tag.kind = SURFACE_KIND_NATIVE;
    toplevel->tag.owner = toplevel;
    toplevel->scene_tree->node.data = &toplevel->tag;
    xdg_toplevel->base->data = toplevel->scene_tree;
    toplevel->map.notify = xdg_toplevel_map;
    wl_signal_add(&xdg_toplevel->base->surface->events.map, &toplevel->map);
    toplevel->unmap.notify = xdg_toplevel_unmap;
    wl_signal_add(&xdg_toplevel->base->surface->events.unmap, &toplevel->unmap);
    toplevel->commit.notify = xdg_toplevel_commit;
    wl_signal_add(&xdg_toplevel->base->surface->events.commit, &toplevel->commit);
    toplevel->destroy.notify = xdg_toplevel_destroy;
    wl_signal_add(&xdg_toplevel->events.destroy, &toplevel->destroy);
    toplevel->request_move.notify = xdg_toplevel_request_move;
    wl_signal_add(&xdg_toplevel->events.request_move, &toplevel->request_move);
    toplevel->request_resize.notify = xdg_toplevel_request_resize;
    wl_signal_add(&xdg_toplevel->events.request_resize, &toplevel->request_resize);
    toplevel->request_maximize.notify = xdg_toplevel_request_maximize;
    wl_signal_add(&xdg_toplevel->events.request_maximize, &toplevel->request_maximize);
    toplevel->request_fullscreen.notify = xdg_toplevel_request_fullscreen;
    wl_signal_add(&xdg_toplevel->events.request_fullscreen,
                  &toplevel->request_fullscreen);
}

/* ---------------------------------------------------------- X11 listener */

static int open_x_socket(const char *path) {
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    if (fd < 0) {
        return -1;
    }
    struct sockaddr_un address = {.sun_family = AF_UNIX};
    snprintf(address.sun_path, sizeof(address.sun_path), "%s", path);
    unlink(path);
    if (bind(fd, (struct sockaddr *)&address, sizeof(address)) < 0) {
        close(fd);
        return -1;
    }
    if (listen(fd, 8) < 0) {
        close(fd);
        unlink(path);
        return -1;
    }
    return fd;
}

static bool extension_bit(const char *name, uint32_t *bit) {
    static const struct {
        const char *name;
        uint32_t bit;
    } names[] = {
        {"xc-misc", XSV_EXTENSION_XC_MISC},
        {"shape", XSV_EXTENSION_SHAPE},
        {"render", XSV_EXTENSION_RENDER},
        {"xfixes-damage", XSV_EXTENSION_XFIXES_DAMAGE},
        {"present", XSV_EXTENSION_PRESENT},
        {"xkb", XSV_EXTENSION_XKB},
        {"randr", XSV_EXTENSION_RANDR},
        {"shm", XSV_EXTENSION_SHM},
        {"xi2", XSV_EXTENSION_XI2},
        {"xtest", XSV_EXTENSION_XTEST},
    };
    for (size_t i = 0; i < sizeof(names) / sizeof(names[0]); i++) {
        if (strcmp(name, names[i].name) == 0) {
            *bit = names[i].bit;
            return true;
        }
    }
    return false;
}

/* Comma-separated extension selection; `core` selects none.  An unknown name
 * is fatal so a misspelt UAT profile cannot silently fall back to core-only. */
static bool parse_extensions(const char *list, uint32_t *mask) {
    *mask = 0;
    if (list == NULL || list[0] == '\0' || strcmp(list, "core") == 0) {
        return true;
    }
    char buffer[256];
    if (strlen(list) >= sizeof(buffer)) {
        fprintf(stderr, "extension list is too long\n");
        return false;
    }
    snprintf(buffer, sizeof(buffer), "%s", list);
    char *cursor = buffer;
    while (cursor != NULL) {
        char *comma = strchr(cursor, ',');
        if (comma != NULL) {
            *comma = '\0';
        }
        uint32_t bit = 0;
        if (!extension_bit(cursor, &bit)) {
            fprintf(stderr, "unknown extension '%s'\n", cursor);
            return false;
        }
        *mask |= bit;
        cursor = comma != NULL ? comma + 1 : NULL;
    }
    return true;
}

/* ABI major 2 profiles this example can host.  The GPU profiles need a device
 * and are refused here; `xwm_icccm_ewmh` uses the host's role-XWM connection
 * and policy loop. */
#define PROFILE_XWM_BIT (UINT64_C(1) << 1)
#define PROFILE_RANDR_LOGICAL_BIT (UINT64_C(1) << 7)
#define HOST_PROFILE_MASK                                                    \
    (UINT64_C(1) << 0 /* core_modern */ | PROFILE_XWM_BIT |                  \
     UINT64_C(1) << 2 /* render_argb */ | HOST_INPUT_PROFILE_BIT |              \
     PROFILE_RANDR_LOGICAL_BIT |                                              \
     UINT64_C(1) << 8 /* shm_fd */)

static bool profile_bit(const char *name, uint64_t *bit) {
    static const struct {
        const char *name;
        uint64_t bit;
    } names[] = {
        {"core_modern", UINT64_C(1) << 0},
        {"xwm_icccm_ewmh", UINT64_C(1) << 1},
        {"render_argb", UINT64_C(1) << 2},
        {"present_software", UINT64_C(1) << 3},
        {"dri3_dmabuf", UINT64_C(1) << 4},
        {"present_timeline", UINT64_C(1) << 5},
        {"xi2_modern", UINT64_C(1) << 6},
        {"randr_logical", UINT64_C(1) << 7},
        {"shm_fd", UINT64_C(1) << 8},
    };
    for (size_t index = 0; index < sizeof(names) / sizeof(names[0]); index++) {
        if (strcmp(name, names[index].name) == 0) {
            *bit = names[index].bit;
            return true;
        }
    }
    return false;
}

/* Comma-separated ABI major 2 profile selection.  Any unknown name or a
 * profile this host cannot serve is fatal: a misspelt UAT selection must not
 * silently create a v1 or a narrower v2 instance. */
static bool parse_profiles(const char *list, uint64_t *mask) {
    *mask = 0;
    if (list == NULL || list[0] == '\0') {
        fprintf(stderr, "an empty --profiles list cannot select ABI v2\n");
        return false;
    }
    char buffer[256];
    if (strlen(list) >= sizeof(buffer)) {
        fprintf(stderr, "profile list is too long\n");
        return false;
    }
    snprintf(buffer, sizeof(buffer), "%s", list);
    char *cursor = buffer;
    while (cursor != NULL) {
        char *comma = strchr(cursor, ',');
        if (comma != NULL) {
            *comma = '\0';
        }
        uint64_t bit = 0;
        if (!profile_bit(cursor, &bit)) {
            fprintf(stderr, "unknown profile '%s'\n", cursor);
            return false;
        }
        if ((bit & ~HOST_PROFILE_MASK) != 0) {
            fprintf(stderr,
                    "profile '%s' is not hosted by this example "
                    "(supported: core_modern, xwm_icccm_ewmh, render_argb, "
                    "xi2_modern, randr_logical, shm_fd)\n",
                    cursor);
            return false;
        }
        *mask |= bit;
        cursor = comma != NULL ? comma + 1 : NULL;
    }
    return true;
}

static bool load_cookie(struct server *server, const char *cookie_hex) {
    server->cookie_len = 0;
    if (cookie_hex == NULL) {
        return true;
    }
    size_t length = strlen(cookie_hex);
    if (length % 2 != 0 || length / 2 > sizeof(server->cookie)) {
        fprintf(stderr, "cookie must be an even-length hex string\n");
        return false;
    }
    for (size_t i = 0; i < length; i += 2) {
        unsigned int value = 0;
        if (sscanf(cookie_hex + i, "%2x", &value) != 1) {
            fprintf(stderr, "invalid cookie hex\n");
            return false;
        }
        server->cookie[server->cookie_len++] = (uint8_t)value;
    }
    return true;
}

static bool create_xsv(struct server *server, const char *cookie_hex, uint32_t extensions) {
    if (!load_cookie(server, cookie_hex)) {
        return false;
    }
    xsv_config config;
    memset(&config, 0, sizeof(config));
    /* Version 2 carries enabled_extensions; selecting any profile uses it so
     * the host, the library and the trace all name the same configuration. */
    config.size = extensions != 0 ? XSV_CONFIG_V2_BYTES : XSV_CONFIG_V1_BYTES;
    config.abi_version =
        extensions != 0 ? XSV_CONFIG_VERSION_EXTENSIONS : xsv_abi_version();
    config.root_width = (uint32_t)server->output_width;
    config.root_height = (uint32_t)server->output_height;
    config.max_clients = 8;
    config.max_request_units = 4096;
    config.max_pixmap_bytes = 64u * 1024u * 1024u;
    config.max_surfaces = 64;
    config.frame_credit = 2;
    config.max_leases = 64;
    config.max_queued_input = 64;
    config.max_output_bytes = 1u * 1024u * 1024u;
    config.cookie = server->cookie_len > 0 ? server->cookie : NULL;
    config.cookie_len = (uint32_t)server->cookie_len;
    config.enabled_extensions = extensions;
    xsv_status status = xsv_create(&config, &server->xsv);
    if (status != XSV_OK) {
        fprintf(stderr, "xsv_create failed: %s\n", status_name(status));
        return false;
    }
    return true;
}

static bool create_xsv_v2(struct server *server, const char *cookie_hex,
                          uint64_t profiles) {
    if (!load_cookie(server, cookie_hex)) {
        return false;
    }
    if (server->cookie_len == 0) {
        fprintf(stderr, "an ABI v2 instance requires --cookie\n");
        return false;
    }
    xsv_config_v2 config;
    memset(&config, 0, sizeof(config));
    config.size = sizeof(config);
    config.abi_version = XSV_ABI_VERSION_V2;
    config.root_width = (uint32_t)server->output_width;
    config.root_height = (uint32_t)server->output_height;
    config.max_clients = 8;
    config.max_windows = server->max_windows;
    config.max_pixmaps = 64;
    config.max_bytes = 64u * 1024u * 1024u;
    config.max_pending_events = server->max_pending_events;
    config.max_fds = 64;
    config.max_xwm_resources = 64;
    config.max_request_units = 4096;
    config.max_output_bytes = 1u * 1024u * 1024u;
    config.max_queued_input = 64;
    config.cookie = server->cookie;
    config.cookie_len = (uint32_t)server->cookie_len;
    config.enabled_profiles = profiles;
    config.max_buffer_bytes = 64u * 1024u * 1024u;
    xsv_status_v2 status = xsv_create_v2(&config, &server->xsv);
    if (status != XSV_V2_OK) {
        if (server->host_input_enabled) {
            trace_json(server,
                       "\"event\":\"host_input_capability\","
                       "\"status\":\"UNSUPPORTED\",\"reason\":\"create\"");
        }
        fprintf(stderr, "xsv_create_v2 failed: %s\n", status_name_v2(status));
        return false;
    }
    return true;
}

/* Open the host's own X11 connection to the instance it is embedding.  The
 * socketpair peer is adopted by the library, so the host module speaks X11 on
 * this end exactly like any other client (C-166, C-167). */
static bool host_pump(void *context) {
    struct server *server = context;
    /* While a host X11 round trip awaits its reply, only dispatch the
     * library so no policy event can re-enter this connection before the
     * outer wait consumes its reply. */
    bool previous = server->suppress_event_drain;
    server->suppress_event_drain = true;
    if (server->host_pump_delay_ms > 0 && server->seat_active) {
        trace_json(server,
                   "\"event\":\"host_pump_delay\",\"phase\":\"begin\",\"ms\":%d",
                   server->host_pump_delay_ms);
        struct timespec delay = {
            .tv_sec = server->host_pump_delay_ms / 1000,
            .tv_nsec =
                (long)(server->host_pump_delay_ms % 1000) * 1000000L,
        };
        while (nanosleep(&delay, &delay) != 0 && errno == EINTR) {
        }
        trace_json(server, "\"event\":\"host_pump_delay\",\"phase\":\"end\"");
    }
    bool pumped = xsv_pump_budget(server, BRIDGE_DISPATCH_BUDGET);
    server->suppress_event_drain = previous;
    return pumped;
}

/* Adopt one end of a fresh stream and return the other, or -1 when the host
 * cannot own another client. */
static int open_host_fd(struct server *server, uint32_t role) {
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, pair) != 0) {
        return -1;
    }
    uint32_t status =
        server->abi_v2
            ? (uint32_t)xsv_adopt_client_v2(server->xsv, pair[0], role)
            : (uint32_t)xsv_adopt_client(server->xsv, pair[0]);
    if (status != 0) {
        close(pair[0]);
        close(pair[1]);
        return -1;
    }
    return pair[1];
}

static bool xwm_role_enabled(const struct server *server) {
    return server->abi_v2 &&
           (server->enabled_profiles & PROFILE_XWM_BIT) != 0;
}

static struct host_xwm *open_host_xwm(struct server *server) {
    bool role_xwm = xwm_role_enabled(server);
    int fd = open_host_fd(server, role_xwm ? XSV_CLIENT_XWM
                                            : XSV_CLIENT_APPLICATION);
    if (fd < 0) {
        return NULL;
    }
    struct host_xwm *xwm =
        role_xwm
            ? host_xwm_open_role(fd, host_pump, server)
            : host_xwm_open(fd, server->cookie, server->cookie_len, host_pump,
                            server);
    if (xwm == NULL) {
        return NULL;
    }
    xsv_pump(server);
    return xwm;
}

static struct host_xsettings *open_host_xsettings(struct server *server) {
    int fd = open_host_fd(server, XSV_CLIENT_APPLICATION);
    if (fd < 0) {
        return NULL;
    }
    struct host_xsettings *settings = host_xsettings_open(
        fd, server->cookie, server->cookie_len, host_pump, server);
    if (settings == NULL) {
        return NULL;
    }
    xsv_pump(server);
    return settings;
}

/* ------------------------------------------------------- logical display */

static xsv_status_v2 host_display_submit(struct server *server,
                                         const char *reason,
                                         uint64_t generation,
                                         const uint32_t root[4],
                                         const xsv_output_v2 *outputs,
                                         uint32_t count) {
    uint64_t expected = server->display_generation;
    xsv_topology_v2 topology;
    memset(&topology, 0, sizeof(topology));
    topology.size = sizeof(topology);
    topology.abi_version = XSV_ABI_VERSION_V2;
    topology.output_count = count;
    topology.reserved = 0;
    topology.topology_generation = generation;
    topology.root_width = root[0];
    topology.root_height = root[1];
    topology.root_width_mm = root[2];
    topology.root_height_mm = root[3];
    topology.outputs = count > 0 ? outputs : NULL;
    char formatted[2048];
    host_format_outputs(formatted, sizeof(formatted), outputs, count);
    trace_json(server,
               "\"event\":\"host_submit_topology\",\"reason\":\"%s\","
               "\"expected\":%llu,\"topology_generation\":%llu,"
               "\"root\":[%u,%u,%u,%u],\"output_count\":%u,\"outputs\":[%s]",
               reason, (unsigned long long)expected,
               (unsigned long long)generation, root[0], root[1], root[2],
               root[3], count, formatted);
    xsv_status_v2 status =
        xsv_submit_topology_v2(server->xsv, expected, &topology);
    trace_json(server,
               "\"event\":\"host_submit_result\",\"reason\":\"%s\","
               "\"expected\":%llu,\"topology_generation\":%llu,"
               "\"status\":\"%s\"",
               reason, (unsigned long long)expected,
               (unsigned long long)generation, status_name_v2(status));
    return status;
}

static bool host_display_initialize(struct server *server) {
    if (!server->logical_display) {
        return true;
    }
    int width = server->output_width;
    int height = server->output_height;
    if (width < 2 || height < 1) {
        fprintf(stderr,
                "randr_logical requires an output at least 2 pixels wide\n");
        return false;
    }
    int a_width = width >= 700 ? 600 : width / 2;
    if (a_width < 1) {
        a_width = 1;
    }
    int b_width = width - a_width;
    if (b_width < 1) {
        fprintf(stderr, "invalid logical output split for width %d\n", width);
        return false;
    }
    server->logical_a_width = a_width;
    server->logical_b_width = b_width;
    server->logical_height = height;
    uint32_t root[4] = {(uint32_t)width, (uint32_t)height, 0, 0};
    xsv_output_v2 outputs[2];
    host_output_fill(&outputs[0], 40,
                     XSV_OUTPUT_CONNECTED | XSV_OUTPUT_ACTIVE |
                         XSV_OUTPUT_PRIMARY,
                     2, 0, 0, (uint32_t)a_width, (uint32_t)height);
    host_output_fill(&outputs[1], 41,
                     XSV_OUTPUT_CONNECTED | XSV_OUTPUT_ACTIVE, 2, a_width, 0,
                     (uint32_t)b_width, (uint32_t)height);
    xsv_status_v2 status =
        host_display_submit(server, "initial", 2, root, outputs, 2);
    if (status != XSV_V2_OK) {
        fprintf(stderr, "initial logical topology failed: %s\n",
                status_name_v2(status));
        return false;
    }
    xsv_pump(server);
    if (server->display_generation != 2 ||
        server->display_output_count != 2 || !server->display_active ||
        server->display_target_output_id != 40) {
        fprintf(stderr, "initial logical topology was not committed\n");
        return false;
    }
    return true;
}

static bool host_control_is_submit(const char *command) {
    return strcmp(command, "remove-a") == 0 ||
           strcmp(command, "remove-b") == 0 ||
           strcmp(command, "restore-a") == 0 ||
           strcmp(command, "primary-a") == 0;
}

static xsv_status_v2 host_control_submit(struct server *server,
                                         const char *command) {
    if (!server->logical_display) {
        return XSV_V2_INVALID;
    }
    uint64_t generation = server->display_generation + 1;
    uint32_t root[4] = {server->display_root_width,
                        server->display_root_height,
                        server->display_root_width_mm,
                        server->display_root_height_mm};
    xsv_output_v2 outputs[2];
    uint32_t count = 0;
    if (strcmp(command, "remove-a") == 0) {
        root[0] = (uint32_t)server->logical_b_width;
        root[1] = (uint32_t)server->logical_height;
        root[2] = 0;
        root[3] = 0;
        host_output_fill(&outputs[0], 41,
                         XSV_OUTPUT_CONNECTED | XSV_OUTPUT_ACTIVE,
                         generation, 0, 0,
                         (uint32_t)server->logical_b_width,
                         (uint32_t)server->logical_height);
        count = 1;
    } else if (strcmp(command, "remove-b") == 0) {
        count = 0;
    } else if (strcmp(command, "restore-a") == 0) {
        root[0] = (uint32_t)server->logical_a_width;
        root[1] = (uint32_t)server->logical_height;
        root[2] = 0;
        root[3] = 0;
        host_output_fill(&outputs[0], 40,
                         XSV_OUTPUT_CONNECTED | XSV_OUTPUT_ACTIVE |
                             XSV_OUTPUT_PRIMARY,
                         generation, 0, 0,
                         (uint32_t)server->logical_a_width,
                         (uint32_t)server->logical_height);
        count = 1;
    } else if (strcmp(command, "primary-a") == 0) {
        root[0] = (uint32_t)server->output_width;
        root[1] = (uint32_t)server->logical_height;
        root[2] = 0;
        root[3] = 0;
        host_output_fill(&outputs[0], 40,
                         XSV_OUTPUT_CONNECTED | XSV_OUTPUT_ACTIVE |
                             XSV_OUTPUT_PRIMARY,
                         generation, 0, 0,
                         (uint32_t)server->logical_a_width,
                         (uint32_t)server->logical_height);
        host_output_fill(&outputs[1], 41,
                         XSV_OUTPUT_CONNECTED | XSV_OUTPUT_ACTIVE,
                         generation, server->logical_a_width, 0,
                         (uint32_t)server->logical_b_width,
                         (uint32_t)server->logical_height);
        count = 2;
    } else {
        return XSV_V2_INVALID;
    }
    xsv_status_v2 status =
        host_display_submit(server, command, generation, root, outputs, count);
    if (status == XSV_V2_OK) {
        xsv_pump(server);
    }
    return status;
}

static void host_control_command(struct server *server, char *line) {
    while (*line == ' ' || *line == '\t' || *line == '\r') {
        line++;
    }
    size_t length = strlen(line);
    while (length > 0 && (line[length - 1] == ' ' ||
                          line[length - 1] == '\t' ||
                          line[length - 1] == '\r')) {
        line[--length] = '\0';
    }
    if (length == 0) {
        return;
    }
    char *command = strtok(line, " \t");
    if (command == NULL) {
        return;
    }
    if (strcmp(command, "reject-next") == 0) {
        server->display_reject_next = true;
        trace_json(server,
                   "\"event\":\"host_control\",\"command\":\"reject-next\","
                   "\"status\":\"OK\"");
        return;
    }
    if (strcmp(command, "status") == 0) {
        trace_json(server,
                   "\"event\":\"host_control\",\"command\":\"status\","
                   "\"status\":\"OK\",\"topology_generation\":%llu,"
                   "\"root\":[%u,%u,%u,%u],\"output_count\":%u,"
                   "\"active\":%s,\"target_output_id\":%u,"
                   "\"target\":[%d,%d,%u,%u]",
                   (unsigned long long)server->display_generation,
                   server->display_root_width, server->display_root_height,
                   server->display_root_width_mm,
                   server->display_root_height_mm,
                   server->display_output_count,
                   server->display_active ? "true" : "false",
                   server->display_target_output_id,
                   server->display_target_x, server->display_target_y,
                   server->display_target_width,
                   server->display_target_height);
        return;
    }
    if (strcmp(command, "input-status") == 0) {
        char *tag = strtok(NULL, " \t");
        struct host_input_source *pointer =
            host_input_source_first(server, HOST_INPUT_ROLE_POINTER);
        struct host_input_source *keyboard =
            host_input_source_first(server, HOST_INPUT_ROLE_KEYBOARD);
        struct host_input_source *touch =
            host_input_source_first(server, HOST_INPUT_ROLE_TOUCH);
        char pointers[256] = "";
        size_t used = 0;
        struct host_input_source *candidate;
        wl_list_for_each(candidate, &server->input_sources, link) {
            if (candidate->role != HOST_INPUT_ROLE_POINTER) {
                continue;
            }
            int written = snprintf(pointers + used, sizeof(pointers) - used,
                                   "%s%u", used == 0 ? "" : ",",
                                   candidate->grant_id);
            if (written < 0 || (size_t)written >= sizeof(pointers) - used) {
                break;
            }
            used += (size_t)written;
        }
        trace_json(server,
                   "\"event\":\"input_status\",\"enabled\":%s,"
                   "\"seat_active\":%s,\"locked\":%s,"
                   "\"keymap_revision\":%llu,\"pointer\":%u,"
                   "\"pointers\":[%s],\"tag\":\"%s\","
                   "\"keyboard\":%u,\"touch\":%u,\"next_grant\":%u",
                   server->host_input_enabled ? "true" : "false",
                   server->seat_active ? "true" : "false",
                   server->input_locked ? "true" : "false",
                   (unsigned long long)server->host_input_keymap_revision,
                   pointer != NULL ? pointer->grant_id : 0, pointers,
                   tag != NULL ? tag : "",
                   keyboard != NULL ? keyboard->grant_id : 0,
                   touch != NULL ? touch->grant_id : 0,
                   server->host_input_next_grant_id);
        return;
    }
    if (strcmp(command, "input-reload-keymap") == 0) {
        xsv_status status = host_input_reload_keymap(server);
        trace_json(server,
                   "\"event\":\"host_control\","
                   "\"command\":\"input-reload-keymap\",\"status\":\"%s\"",
                   status_name(status));
        return;
    }
    if (strcmp(command, "input-set-group") == 0) {
        char *group_text = strtok(NULL, " \t");
        char *mode = strtok(NULL, " \t");
        uint32_t group = 0;
        bool latch = false;
        xsv_status status = XSV_INVALID;
        if (group_text != NULL &&
            sscanf(group_text, "%u", &group) == 1 && group < 4) {
            latch = mode != NULL && strcmp(mode, "latch") == 0;
            status = host_input_set_group(server, group, latch, now_ms());
        }
        trace_json(server,
                   "\"event\":\"host_control\",\"command\":\"input-set-group\","
                   "\"status\":\"%s\"",
                   status_name(status));
        return;
    }
    if (strcmp(command, "input-grant") == 0) {
        xsv_status status = host_input_grant_devices(server);
        trace_json(server,
                   "\"event\":\"host_control\",\"command\":\"input-grant\","
                   "\"status\":\"%s\"",
                   status_name(status));
        return;
    }
    if (strcmp(command, "input-regrant") == 0 ||
        strcmp(command, "input-revoke") == 0) {
        bool revoke = strcmp(command, "input-revoke") == 0;
        char *role = strtok(NULL, " \t");
        char *selector = strtok(NULL, " \t");
        enum host_input_role parsed = HOST_INPUT_ROLE_POINTER;
        bool valid_role = true;
        if (role != NULL && strcmp(role, "pointer") == 0) {
            parsed = HOST_INPUT_ROLE_POINTER;
        } else if (role != NULL && strcmp(role, "keyboard") == 0) {
            parsed = HOST_INPUT_ROLE_KEYBOARD;
        } else if (role != NULL && strcmp(role, "touch") == 0) {
            parsed = HOST_INPUT_ROLE_TOUCH;
        } else {
            valid_role = false;
        }
        struct host_input_source *source = NULL;
        if (valid_role) {
            unsigned long wanted = 0;
            bool has_selector = selector != NULL &&
                                sscanf(selector, "%lu", &wanted) == 1;
            size_t ordinal = 0;
            struct host_input_source *candidate;
            wl_list_for_each(candidate, &server->input_sources, link) {
                if (candidate->role != parsed) {
                    continue;
                }
                if (!has_selector) {
                    source = candidate;
                    break;
                }
                if (revoke ? candidate->grant_id == wanted : ++ordinal == wanted) {
                    source = candidate;
                    break;
                }
            }
        }
        xsv_status status = XSV_INVALID;
        if (!server->host_input_enabled) {
            status = XSV_INVALID;
        } else if (source == NULL) {
            status = XSV_NOT_FOUND;
        } else {
            status = revoke ? host_input_revoke_source(server, source)
                            : host_input_grant_source(server, source);
        }
        trace_json(server,
                   "\"event\":\"host_control\",\"command\":\"%s\","
                   "\"status\":\"%s\"",
                   command, status_name(status));
        return;
    }
    if (strcmp(command, "lock") == 0 || strcmp(command, "unlock") == 0 ||
        strcmp(command, "seat-switch") == 0) {
        xsv_status status = XSV_OK;
        if (!server->host_input_enabled) {
            status = XSV_INVALID;
        } else if (strcmp(command, "lock") == 0) {
            server->input_locked = true;
            deactivate_seat(server);
            trace_json(server, "\"event\":\"phase\",\"name\":\"lock\"");
        } else if (strcmp(command, "unlock") == 0) {
            server->input_locked = false;
            activate_seat(server, server->cursor->x, server->cursor->y);
            trace_json(server, "\"event\":\"phase\",\"name\":\"unlock\"");
        } else {
            server->input_locked = false;
            deactivate_seat(server);
            activate_seat(server, server->cursor->x, server->cursor->y);
            trace_json(server, "\"event\":\"phase\",\"name\":\"seat-switch\"");
        }
        trace_json(server,
                   "\"event\":\"host_control\",\"command\":\"%s\","
                   "\"status\":\"%s\"",
                   command, status_name(status));
        return;
    }
    if (!host_control_is_submit(command)) {
        trace_json(server,
                   "\"event\":\"host_control\",\"command\":\"%s\","
                   "\"status\":\"UNKNOWN\"",
                   command);
        return;
    }
    xsv_status_v2 status = host_control_submit(server, command);
    trace_json(server,
               "\"event\":\"host_control\",\"command\":\"%s\","
               "\"status\":\"%s\"",
               command, status_name_v2(status));
}

static int handle_control_read(int fd, uint32_t mask, void *data) {
    (void)mask;
    struct server *server = data;
    for (;;) {
        if (server->control_buf_len >= sizeof(server->control_buf) - 1) {
            server->control_buf_len = 0;
        }
        ssize_t got =
            read(fd, server->control_buf + server->control_buf_len,
                 sizeof(server->control_buf) - 1 - server->control_buf_len);
        if (got > 0) {
            server->control_buf_len += (size_t)got;
            server->control_buf[server->control_buf_len] = '\0';
            char *start = server->control_buf;
            char *newline = NULL;
            while ((newline = strchr(start, '\n')) != NULL) {
                *newline = '\0';
                host_control_command(server, start);
                start = newline + 1;
            }
            size_t remaining = strlen(start);
            if (remaining > 0 && start != server->control_buf) {
                memmove(server->control_buf, start, remaining);
            }
            server->control_buf_len = remaining;
            continue;
        }
        if (got < 0 && errno == EINTR) {
            continue;
        }
        return 0;
    }
}

static bool open_control_fifo(struct server *server,
                              struct wl_event_loop *loop) {
    if (server->control_fifo[0] == '\0') {
        return true;
    }
    if (!host_control_fifo_create(server->control_fifo,
                                  &server->control_fifo_state)) {
        fprintf(stderr,
                "control fifo path already exists or cannot be created: %s\n",
                server->control_fifo);
        return false;
    }
    int fd = open(server->control_fifo, O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) {
        perror("control fifo open");
        host_control_fifo_cleanup(server->control_fifo,
                                  &server->control_fifo_state);
        return false;
    }
    server->control_fd = fd;
    server->control_source = wl_event_loop_add_fd(
        loop, fd, WL_EVENT_READABLE, handle_control_read, server);
    if (server->control_source == NULL) {
        close(fd);
        server->control_fd = -1;
        host_control_fifo_cleanup(server->control_fifo,
                                  &server->control_fifo_state);
        return false;
    }
    return true;
}


/* ---------------------------------------------------------------- startup */

static bool parse_positive_u32(const char *text, uint32_t *out) {
    if (text == NULL || text[0] == '\0') {
        return false;
    }
    errno = 0;
    char *end = NULL;
    unsigned long value = strtoul(text, &end, 10);
    if (errno != 0 || end == text || *end != '\0' || value == 0 ||
        value > UINT32_MAX) {
        return false;
    }
    *out = (uint32_t)value;
    return true;
}

static void usage(const char *program) {
    fprintf(stderr,
            "usage: %s --x11-socket PATH --cookie HEX [options]\n"
            "  --socket NAME            Wayland socket name (default xsv-example)\n"
            "  --width N --height N     output size (default %d x %d)\n"
            "  --extensions LIST        comma-separated extension profile (ABI v1)\n"
            "                           (core, xc-misc, shape, render,\n"
            "                            xfixes-damage, present, xkb, randr, shm,\n"
            "                            xi2, xtest)\n"
            "  --profiles LIST          select ABI v2 profiles instead of v1:\n"
            "                           core_modern, xwm_icccm_ewmh, render_argb,\n"
            "                           xi2_modern, randr_logical, shm_fd\n"
            "  --control-fifo PATH      host display control FIFO (randr_logical)\n"
            "  --max-pending-events N   ABI v2 event queue capacity (default 128)\n"
            "  --max-windows N          ABI v2 window quota (default 64)\n"
            "  --x11-above-native       raise the X tree above native windows on map\n"
            "  --capture-dir PATH       SIGUSR1 writes frame-N.ppm here\n"
            "  --trace PATH             write JSON-lines transitions\n"
            "  --present-delay-ms N     hold presented X frames for N ms\n"
            "  --host-pump-delay-ms N   UAT: pause host X11 pump for N ms\n"
            "  --test-input             expose the UAT virtual input protocols\n"
            "  --native-x N --native-y N  native toplevel placement\n",
            program, DEFAULT_WIDTH, DEFAULT_HEIGHT);
}

int main(int argc, char *argv[]) {
    wlr_log_init(WLR_ERROR, NULL);
    struct server server = {0};
    server.output_width = DEFAULT_WIDTH;
    server.output_height = DEFAULT_HEIGHT;
    server.native_x = 620;
    server.native_y = 90;
    server.max_pending_events = 128;
    server.max_windows = 64;
    server.display_active = true;
    server.display_generation = 1;
    server.control_fd = -1;
    const char *wayland_socket = "xsv-example";
    const char *trace_path = NULL;
    const char *capture_dir = NULL;
    const char *cookie_hex = NULL;
    uint32_t extensions = 0;
    uint64_t profiles = 0;
    bool profiles_set = false;
    server.x_socket[0] = '\0';

    static const struct option options[] = {
        {"socket", required_argument, NULL, 's'},
        {"width", required_argument, NULL, 'w'},
        {"height", required_argument, NULL, 'h'},
        {"x11-socket", required_argument, NULL, 'x'},
        {"cookie", required_argument, NULL, 'c'},
        {"trace", required_argument, NULL, 't'},
        {"capture-dir", required_argument, NULL, 'C'},
        {"extensions", required_argument, NULL, 'e'},
        {"profiles", required_argument, NULL, 'p'},
        {"control-fifo", required_argument, NULL, 'F'},
        {"max-pending-events", required_argument, NULL, 'P'},
        {"max-windows", required_argument, NULL, 'W'},
        {"x11-above-native", no_argument, NULL, 'A'},
        {"present-delay-ms", required_argument, NULL, 'd'},
        {"host-pump-delay-ms", required_argument, NULL, 'H'},
        {"test-input", no_argument, NULL, 'T'},
        {"native-x", required_argument, NULL, 'X'},
        {"native-y", required_argument, NULL, 'Y'},
        {"help", no_argument, NULL, '?'},
        {NULL, 0, NULL, 0},
    };
    int option = 0;
    while ((option = getopt_long(argc, argv, "", options, NULL)) != -1) {
        switch (option) {
        case 's': wayland_socket = optarg; break;
        case 'w': server.output_width = atoi(optarg); break;
        case 'h': server.output_height = atoi(optarg); break;
        case 'x': snprintf(server.x_socket, sizeof(server.x_socket), "%s", optarg); break;
        case 'c': cookie_hex = optarg; break;
        case 't': trace_path = optarg; break;
        case 'e':
            if (!parse_extensions(optarg, &extensions)) {
                return 2;
            }
            break;
        case 'p':
            if (!parse_profiles(optarg, &profiles)) {
                return 2;
            }
            profiles_set = true;
            break;
        case 'F':
            if (!host_control_path_copy(optarg, server.control_fifo,
                                        sizeof(server.control_fifo))) {
                fprintf(stderr, "invalid --control-fifo path '%s'\n", optarg);
                return 2;
            }
            break;
        case 'P':
            if (!parse_positive_u32(optarg, &server.max_pending_events)) {
                fprintf(stderr, "invalid --max-pending-events '%s'\n", optarg);
                return 2;
            }
            break;
        case 'W':
            if (!parse_positive_u32(optarg, &server.max_windows)) {
                fprintf(stderr, "invalid --max-windows '%s'\n", optarg);
                return 2;
            }
            break;
        case 'A': server.x11_above_native = true; break;
        case 'C': capture_dir = optarg; break;
        case 'd': server.presentation_delay_ms = atoi(optarg); break;
        case 'H': server.host_pump_delay_ms = atoi(optarg); break;
        case 'T': server.test_input = true; break;
        case 'X': server.native_x = atoi(optarg); break;
        case 'Y': server.native_y = atoi(optarg); break;
        default: usage(argv[0]); return 2;
        }
    }
    if (profiles_set && extensions != 0) {
        fprintf(stderr, "--profiles and --extensions select different ABI versions\n");
        return 2;
    }
    server.abi_v2 = profiles_set;
    server.enabled_profiles = profiles;
    server.logical_display =
        server.abi_v2 && (profiles & PROFILE_RANDR_LOGICAL_BIT) != 0;
    server.host_input_enabled =
        server.abi_v2 && (profiles & HOST_INPUT_PROFILE_BIT) != 0;
    server.host_input_next_grant_id = 4;
    server.host_input_next_touch_id = 1;
    if (server.x_socket[0] == '\0') {
        usage(argv[0]);
        return 2;
    }
    if (trace_path != NULL) {
        server.trace = fopen(trace_path, "w");
        if (server.trace == NULL) {
            perror("trace");
            return 1;
        }
    }
    if (capture_dir != NULL) {
        snprintf(server.capture_dir, sizeof(server.capture_dir), "%s", capture_dir);
    }
    if (server.host_input_enabled) {
        if (!host_input_resolve(&server.input_api)) {
            trace_json(&server,
                       "\"event\":\"host_input_capability\","
                       "\"status\":\"UNSUPPORTED\",\"reason\":\"symbol\"");
            fprintf(stderr,
                    "modern input unsupported: libxserver lacks the host "
                    "input symbols for xi2_modern\n");
            return 1;
        }
        trace_json(&server,
                   "\"event\":\"host_input_capability\",\"status\":\"OK\","
                   "\"reason\":\"symbol\"");
    }

    server.wl_display = wl_display_create();
    if (server.wl_display == NULL) {
        fprintf(stderr, "wl_display_create failed\n");
        return 1;
    }
    struct wl_event_loop *loop = wl_display_get_event_loop(server.wl_display);
    server.backend = wlr_backend_autocreate(loop, NULL);
    if (server.backend == NULL) {
        fprintf(stderr, "wlr_backend_autocreate failed\n");
        return 1;
    }
    server.renderer = wlr_renderer_autocreate(server.backend);
    if (server.renderer == NULL || !wlr_renderer_init_wl_display(server.renderer,
                                                                 server.wl_display)) {
        fprintf(stderr, "renderer init failed\n");
        return 1;
    }
    server.allocator = wlr_allocator_autocreate(server.backend, server.renderer);
    if (server.allocator == NULL) {
        fprintf(stderr, "allocator init failed\n");
        return 1;
    }
    wlr_compositor_create(server.wl_display, 5, server.renderer);
    wlr_subcompositor_create(server.wl_display);
    wlr_data_device_manager_create(server.wl_display);
    server.output_layout = wlr_output_layout_create(server.wl_display);
    wl_list_init(&server.outputs);
    server.new_output.notify = server_new_output;
    wl_signal_add(&server.backend->events.new_output, &server.new_output);
    server.scene = wlr_scene_create();
    server.scene_layout = wlr_scene_attach_output_layout(server.scene,
                                                         server.output_layout);
    server.x_tree = wlr_scene_tree_create(&server.scene->tree);
    wl_list_init(&server.xsurfaces);
    wl_list_init(&server.retired_leases);
    wl_list_init(&server.toplevels);
    server.xdg_shell = wlr_xdg_shell_create(server.wl_display, 3);
    server.new_xdg_toplevel.notify = server_new_xdg_toplevel;
    wl_signal_add(&server.xdg_shell->events.new_toplevel, &server.new_xdg_toplevel);

    server.cursor = wlr_cursor_create();
    wlr_cursor_attach_output_layout(server.cursor, server.output_layout);
    server.cursor_mgr = wlr_xcursor_manager_create(NULL, 24);
    wlr_xcursor_manager_load(server.cursor_mgr, 1);
    server.cursor_motion.notify = server_cursor_motion;
    wl_signal_add(&server.cursor->events.motion, &server.cursor_motion);
    server.cursor_motion_absolute.notify = server_cursor_motion_absolute;
    wl_signal_add(&server.cursor->events.motion_absolute,
                  &server.cursor_motion_absolute);
    server.cursor_button.notify = server_cursor_button;
    wl_signal_add(&server.cursor->events.button, &server.cursor_button);
    server.cursor_axis.notify = server_cursor_axis;
    wl_signal_add(&server.cursor->events.axis, &server.cursor_axis);
    server.cursor_frame.notify = server_cursor_frame;
    wl_signal_add(&server.cursor->events.frame, &server.cursor_frame);
    server.cursor_touch_down.notify = server_cursor_touch_down;
    wl_signal_add(&server.cursor->events.touch_down, &server.cursor_touch_down);
    server.cursor_touch_motion.notify = server_cursor_touch_motion;
    wl_signal_add(&server.cursor->events.touch_motion,
                  &server.cursor_touch_motion);
    server.cursor_touch_up.notify = server_cursor_touch_up;
    wl_signal_add(&server.cursor->events.touch_up, &server.cursor_touch_up);
    server.cursor_touch_cancel.notify = server_cursor_touch_cancel;
    wl_signal_add(&server.cursor->events.touch_cancel,
                  &server.cursor_touch_cancel);
    server.cursor_touch_frame.notify = server_cursor_touch_frame;
    wl_signal_add(&server.cursor->events.touch_frame,
                  &server.cursor_touch_frame);

    wl_list_init(&server.keyboards);
    wl_list_init(&server.input_sources);
    server.seat = wlr_seat_create(server.wl_display, "seat0");
    server.new_input.notify = server_new_input;
    wl_signal_add(&server.backend->events.new_input, &server.new_input);
    server.request_cursor.notify = seat_request_cursor;
    wl_signal_add(&server.seat->events.request_set_cursor, &server.request_cursor);
    server.pointer_focus_change.notify = seat_pointer_focus_change;
    wl_signal_add(&server.seat->pointer_state.events.focus_change,
                  &server.pointer_focus_change);

    /* Real input devices come from the backend.  The virtual input protocols
     * let a headless UAT driver feed the same seat path with deterministic
     * events (the compositor's input handlers are identical for both). */
    if (server.test_input) {
        struct wlr_virtual_keyboard_manager_v1 *virtual_keyboards =
            wlr_virtual_keyboard_manager_v1_create(server.wl_display);
        server.new_virtual_keyboard.notify = handle_new_virtual_keyboard;
        wl_signal_add(&virtual_keyboards->events.new_virtual_keyboard,
                      &server.new_virtual_keyboard);
        struct wlr_virtual_pointer_manager_v1 *virtual_pointers =
            wlr_virtual_pointer_manager_v1_create(server.wl_display);
        server.new_virtual_pointer.notify = handle_new_virtual_pointer;
        wl_signal_add(&virtual_pointers->events.new_virtual_pointer,
                      &server.new_virtual_pointer);
        if (server.host_input_enabled &&
            wl_global_create(server.wl_display, &xsv_virtual_touch_v1_interface,
                             1, &server, virtual_touch_bind) == NULL) {
            fprintf(stderr, "cannot create virtual touch global\n");
            return 1;
        }
    }

    if (server.abi_v2) {
        if (!create_xsv_v2(&server, cookie_hex, profiles)) {
            return 1;
        }
    } else if (!create_xsv(&server, cookie_hex, extensions)) {
        return 1;
    }
    if (server.host_input_enabled) {
        xsv_host_input_keymap_v2 fixture;
        host_input_build_fixture_keymap(&fixture, 1);
        if (host_input_install_keymap(&server, &fixture) != XSV_OK) {
            fprintf(stderr, "host input keymap installation failed\n");
            xsv_stop(server.xsv);
            xsv_destroy(server.xsv);
            return 1;
        }
        trace_json(&server,
                   "\"event\":\"host_input_capability\",\"status\":\"OK\","
                   "\"profile_bit\":6,\"keymap_revision\":%llu",
                   (unsigned long long)server.host_input_keymap_revision);
    }
    if (!host_display_initialize(&server)) {
        xsv_stop(server.xsv);
        xsv_destroy(server.xsv);
        return 1;
    }

    /* The host's own authenticated X11 connection: it is how window
     * operations address a visible window without the ABI exposing an XID
     * (C-16, C-167).  With `xwm_icccm_ewmh` it is the role-XWM connection and
     * owns the XWM root selections, properties and redirect.  In that profile
     * the application endpoint stays closed until role and root ownership
     * are verified; other profiles keep the optional-host behavior. */
    server.xwm = open_host_xwm(&server);
    if (server.xwm == NULL) {
        trace_json(&server, "\"event\":\"host_xwm\",\"status\":\"UNAVAILABLE\"");
        if (xwm_role_enabled(&server)) {
            fprintf(stderr,
                    "role XWM initialization failed; refusing to open the X11 "
                    "endpoint\n");
            xsv_stop(server.xsv);
            xsv_destroy(server.xsv);
            return 1;
        }
    } else {
        trace_json(&server,
                   "\"event\":\"host_xwm\",\"status\":\"OK\",\"role\":\"%s\","
                   "\"root\":%u,\"wm_s0\":%u,\"composite_manager\":%u,"
                   "\"root_properties\":%u,\"substructure_redirect\":%s",
                   xwm_role_enabled(&server) ? "XWM" : "APPLICATION",
                   host_xwm_root(server.xwm), host_xwm_wm_s0(server.xwm),
                   host_xwm_composite_manager(server.xwm),
                   host_xwm_root_property_count(server.xwm),
                   host_xwm_owns_root(server.xwm) ? "true" : "false");
    }

    server.x_listen_fd = open_x_socket(server.x_socket);
    if (server.x_listen_fd < 0) {
        fprintf(stderr, "cannot listen on %s: %s\n", server.x_socket,
                strerror(errno));
        return 1;
    }

    /* The host-owned XSettings client (C-166): GTK and Qt resolve this live
     * `_XSETTINGS_S0` owner before they read any setting.  It needs one client
     * window, so a quota below three keeps both top-level slots for the XWM
     * batch carrier.  Failure is not fatal; the rest of the session runs. */
    if (server.abi_v2 && server.max_windows < 3) {
        trace_json(&server,
                   "\"event\":\"host_xsettings\",\"status\":\"SKIPPED\","
                   "\"reason\":\"max_windows\",\"max_windows\":%u",
                   server.max_windows);
    } else {
        server.xsettings = open_host_xsettings(&server);
        if (server.xsettings == NULL) {
            trace_json(&server,
                       "\"event\":\"host_xsettings\",\"status\":\"UNAVAILABLE\"");
        } else {
            trace_json(&server,
                       "\"event\":\"host_xsettings\",\"status\":\"OK\","
                       "\"window\":%u",
                       host_xsettings_window(server.xsettings));
        }
    }

    int poll_fd = xsv_poll_fd(server.xsv);
    if (poll_fd < 0) {
        fprintf(stderr, "xsv_poll_fd failed\n");
        return 1;
    }

    wl_event_loop_add_signal(loop, SIGUSR1, handle_sigusr1, &server);
    wl_event_loop_add_signal(loop, SIGINT, handle_sigterm, &server);
    wl_event_loop_add_signal(loop, SIGUSR2, handle_sigusr2, &server);
    wl_event_loop_add_signal(loop, SIGTERM, handle_sigterm, &server);

    const char *socket = wayland_socket;
    if (wl_display_add_socket(server.wl_display, wayland_socket) != 0) {
        fprintf(stderr, "cannot add Wayland socket %s\n", wayland_socket);
        return 1;
    }
    if (!wlr_backend_start(server.backend)) {
        fprintf(stderr, "backend start failed\n");
        return 1;
    }
    if (!open_control_fifo(&server, loop)) {
        return 1;
    }
    trace_json(&server,
               "\"event\":\"fds\",\"poll\":%d,\"listen\":%d,\"loop\":%d",
               poll_fd, server.x_listen_fd, wl_event_loop_get_fd(loop));
    if (server.abi_v2) {
        trace_json(&server,
                   "\"event\":\"ready\",\"abi\":2,\"wayland_socket\":\"%s\","
                   "\"x11_socket\":\"%s\",\"width\":%d,\"height\":%d,"
                   "\"profiles\":%llu,\"max_pending_events\":%u,"
                   "\"max_windows\":%u",
                   socket, server.x_socket, server.output_width,
                   server.output_height, (unsigned long long)profiles,
                   server.max_pending_events, server.max_windows);
    } else {
        trace_json(&server,
                   "\"event\":\"ready\",\"abi\":1,\"wayland_socket\":\"%s\","
                   "\"x11_socket\":\"%s\",\"width\":%d,\"height\":%d,"
                   "\"extensions\":%u",
                   socket, server.x_socket, server.output_width,
                   server.output_height, extensions);
    }
    printf("READY %s %s\n", socket, server.x_socket);
    fflush(stdout);

    /* Explicit owner-thread loop: the wlroots/libwayland event loop (client
     * sockets, timers, signals) and the libxserver descriptor are polled
     * together.  The library descriptor is only polled, never read (C-14). */
    int loop_fd = wl_event_loop_get_fd(loop);
    while (!server.terminating) {
        wl_display_flush_clients(server.wl_display);
        struct pollfd fds[3] = {
            {.fd = loop_fd, .events = POLLIN},
            {.fd = poll_fd, .events = POLLIN},
            {.fd = server.x_listen_fd, .events = POLLIN},
        };
        int ready = poll(fds, 3, -1);
        if (ready < 0) {
            if (errno == EINTR) {
                continue;
            }
            break;
        }
        int handled = 0;
        if ((fds[0].revents & POLLIN) != 0) {
            wl_event_loop_dispatch(loop, 0);
            handled++;
        }
        if ((fds[2].revents & POLLIN) != 0) {
            handle_x_listen(server.x_listen_fd, POLLIN, &server);
            handled++;
        }
        /* poll(2) reports an epoll descriptor as readable without filling
         * revents, so a positive count beyond the other descriptors means the
         * borrowed library descriptor has work (C-14: poll only, never read). */
        if (fds[1].revents != 0 || ready > handled) {
            xsv_pump(&server);
        }
    }

    /* Shut down: release the X11 side first so leases are returned while the
     * scene still exists, then confirm the ABI can destroy the instance. */
    if (server.xsv != NULL) {
        close(server.x_listen_fd);
        unlink(server.x_socket);
        if (server.control_source != NULL) {
            wl_event_source_remove(server.control_source);
            server.control_source = NULL;
        }
        if (server.control_fd >= 0) {
            close(server.control_fd);
            server.control_fd = -1;
        }
        host_control_fifo_cleanup(server.control_fifo,
                                  &server.control_fifo_state);
        /* Close both host connections before the library stops so their
         * descriptors are not adopted by a stopped instance. */
        host_xsettings_close(server.xsettings);
        server.xsettings = NULL;
        host_xwm_close(server.xwm);
        server.xwm = NULL;
        xsv_stop(server.xsv);
        for (struct wl_list *item = server.retired_leases.next;
             item != &server.retired_leases;) {
            struct retired_lease *retired = wl_container_of(item, retired, link);
            item = item->next;
            wl_event_source_remove(retired->timer);
            uint32_t status = release_frame(&server, retired->token, false);
            trace_json(&server,
                       "\"event\":\"frame_done\",\"token\":%llu,"
                       "\"outcome\":\"DROPPED\",\"status\":\"%s\",\"retired\":true",
                       (unsigned long long)retired->token,
                       abi_status_name(&server, status));
            wl_list_remove(&retired->link);
            free(retired);
        }
        for (struct wl_list *item = server.xsurfaces.next;
             item != &server.xsurfaces;) {
            struct xsv_surface *surface = wl_container_of(item, surface, link);
            item = item->next;
            wlr_scene_node_destroy(&surface->tree->node);
            xsv_surface_release_pending(surface, false, "shutdown");
            wl_list_remove(&surface->link);
            free(surface);
        }
        xsv_status destroy_status = xsv_destroy(server.xsv);
        trace_json(&server, "\"event\":\"xsv_destroy\",\"status\":\"%s\"",
                   status_name(destroy_status));
        if (destroy_status != XSV_OK) {
            fprintf(stderr, "xsv_destroy returned %s (outstanding leases)\n",
                    status_name(destroy_status));
        }
    }
    wl_display_destroy_clients(server.wl_display);
    wl_list_remove(&server.new_xdg_toplevel.link);
    if (server.new_virtual_keyboard.link.prev != NULL) {
        wl_list_remove(&server.new_virtual_keyboard.link);
    }
    if (server.new_virtual_pointer.link.prev != NULL) {
        wl_list_remove(&server.new_virtual_pointer.link);
    }
    wl_list_remove(&server.cursor_motion.link);
    wl_list_remove(&server.cursor_motion_absolute.link);
    wl_list_remove(&server.cursor_button.link);
    wl_list_remove(&server.cursor_axis.link);
    wl_list_remove(&server.cursor_frame.link);
    wl_list_remove(&server.cursor_touch_down.link);
    wl_list_remove(&server.cursor_touch_motion.link);
    wl_list_remove(&server.cursor_touch_up.link);
    wl_list_remove(&server.cursor_touch_cancel.link);
    wl_list_remove(&server.cursor_touch_frame.link);
    wl_list_remove(&server.new_input.link);
    wl_list_remove(&server.request_cursor.link);
    wl_list_remove(&server.pointer_focus_change.link);
    wl_list_remove(&server.new_output.link);
    if (server.capture_swapchain != NULL) {
        wlr_swapchain_destroy(server.capture_swapchain);
    }
    wlr_scene_node_destroy(&server.scene->tree.node);
    wlr_xcursor_manager_destroy(server.cursor_mgr);
    wlr_cursor_destroy(server.cursor);
    wlr_allocator_destroy(server.allocator);
    wlr_renderer_destroy(server.renderer);
    wlr_backend_destroy(server.backend);
    wl_display_destroy(server.wl_display);
    if (server.trace != NULL) {
        fclose(server.trace);
    }
    free(server.pending_decisions);
    return 0;
}
