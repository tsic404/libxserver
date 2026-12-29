/*
 * Headless host for the window-operations unit test (C-167, AC-173, TC-280).
 *
 * The host here is the same two things the example compositor is:
 *   - a presentation loop for X11 applications, driven through the v0 ABI;
 *   - the nested window manager, driven through example/src/host-xwm.c, which
 *     is compiled into this carrier so the shipped module is what runs.
 *
 * The applications under test are real X11 clients (`x11-app`): one with a
 * mapped window, an open transient and WM_DELETE_WINDOW declared, and one that
 * maps over the first so window identification has to survive occlusion.
 * The host resolves the window a surface presents, resizes it with
 * ConfigureWindow, then closes it with SendEvent.  No Wayland, no wlroots and
 * no external window manager is involved.
 */
#define _POSIX_C_SOURCE 200809L
#define _DEFAULT_SOURCE

#include "libxserver.h"
#include "host-xwm.h"
#include "host-x11.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define SCENARIO "host-window-operations"
#define DISPATCH_UNITS 4096
/* The resize performed after a queued request backlog drains. */
#define BACKLOG_W 336
#define BACKLOG_H 224
#define BACKLOG_REQUESTS 4000
#define ROOT_WIDTH 1024
#define ROOT_HEIGHT 600
#define MAIN_X 80
#define MAIN_Y 120
#define MAIN_W 320
#define MAIN_H 240
#define DIALOG_X 560
#define DIALOG_Y 120
#define DIALOG_W 160
#define DIALOG_H 120
/* A second application maps over the main window's top-left corner and its
 * centre, leaving only the other corners visible.  A probe at a covered point
 * names this window instead of the one the surface presents. */
#define COVER_X 80
#define COVER_Y 120
#define COVER_W 240
#define COVER_H 200
/* The resize performed while the cover is up. */
#define OCCLUDED_W 360
#define OCCLUDED_H 260
/* The resize performed with the cover gone. */
#define RESIZED_W 400
#define RESIZED_H 300
/* A shaped window whose bounding circle leaves every probe point outside the
 * shape: only its geometry can identify it (C-145, C-167, AC-184, TC-291). */
#define SHAPE_X 560
#define SHAPE_Y 320
#define SHAPE_W 240
#define SHAPE_H 180
#define SHAPE_RESIZE_W 300
#define SHAPE_RESIZE_H 210
#define SHAPE_CIRCLE_X 40
#define SHAPE_CIRCLE_Y 40
#define SHAPE_CIRCLE_R 30
#define MAX_WAIT_MS 8000
#define MAX_SURFACES 8

static xsv_instance *g_instance;
static int g_listener = -1;
static pid_t g_child = -1;
static pid_t g_cover = -1;
static pid_t g_shape = -1;
static struct host_xwm *g_xwm;
static struct host_x11 *g_backlog;
/* One dispatch step is the shipped main-loop budget; the backlog case lowers
 * it so the bridge reply waits behind a legal queue. */
static uint32_t g_dispatch_units = DISPATCH_UNITS;
static const char *g_log_path;
static const char *g_cover_log_path;
static const char *g_shape_log_path;
static const char *g_case = "";
static const char *g_socket_path = "";
static const char *g_cookie_hex = "";

static uint64_t g_destroys;
static uint64_t g_frames;

/* One host-visible surface, in root coordinates.  The host learns these from
 * the ABI candidates only; they are what the XID resolution has to match. */
struct surface_rect {
    uint64_t id;
    int x;
    int y;
    uint32_t width;
    uint32_t height;
    int mapped;
};

static struct surface_rect g_surfaces[MAX_SURFACES];
static size_t g_surface_count;
static uint64_t g_main_surface;

static void fail_line(int line, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL %s:%d [%s]: ", SCENARIO, line, g_case);
    vfprintf(stderr, format, args);
    fprintf(stderr, "\n");
    va_end(args);
    exit(1);
}

#define CHECK(condition, ...)                                                  \
    do {                                                                       \
        if (!(condition)) {                                                    \
            fail_line(__LINE__, __VA_ARGS__);                                  \
        }                                                                      \
    } while (0)

static uint64_t now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}

/* ------------------------------------------------------------- event drain */

static struct surface_rect *surface_by_id(uint64_t id)
{
    for (size_t index = 0; index < g_surface_count; index++) {
        if (g_surfaces[index].id == id) {
            return &g_surfaces[index];
        }
    }
    return NULL;
}

static struct surface_rect *surface_by_rect(int x, int y, uint32_t width,
                                            uint32_t height)
{
    for (size_t index = 0; index < g_surface_count; index++) {
        struct surface_rect *surface = &g_surfaces[index];
        if (!surface->mapped) {
            continue;
        }
        if (surface->x == x && surface->y == y && surface->width == width &&
            surface->height == height) {
            return surface;
        }
    }
    return NULL;
}

static void record_event(const xsv_event *event)
{
    switch (event->header.tag) {
    case XSV_EVENT_UPSERT: {
        const xsv_event_upsert *upsert = &event->data.upsert;
        struct surface_rect *surface = surface_by_id(event->header.surface);
        if (surface == NULL) {
            CHECK(g_surface_count < MAX_SURFACES, "surface table overflow");
            surface = &g_surfaces[g_surface_count++];
            memset(surface, 0, sizeof(*surface));
            surface->id = event->header.surface;
        }
        surface->x = upsert->x;
        surface->y = upsert->y;
        surface->width = upsert->width;
        surface->height = upsert->height;
        surface->mapped = 1;
        break;
    }
    case XSV_EVENT_FRAME: {
        g_frames++;
        xsv_status status =
            xsv_frame_done(g_instance, event->data.frame.token, XSV_PRESENTED);
        CHECK(status == XSV_OK, "frame_done returned %d", (int)status);
        break;
    }
    case XSV_EVENT_HIDE: {
        struct surface_rect *surface = surface_by_id(event->header.surface);
        if (surface != NULL) {
            surface->mapped = 0;
        }
        break;
    }
    case XSV_EVENT_DESTROY: {
        struct surface_rect *surface = surface_by_id(event->header.surface);
        if (surface != NULL) {
            surface->mapped = 0;
        }
        g_destroys++;
        break;
    }
    default:
        break;
    }
}

/* The host loop: dispatch a budget, then drain every queued candidate.  This
 * is also the callback host_xwm runs while it waits for a reply. */
static bool pump_host(void *context)
{
    (void)context;
    for (int index = 0; index < 8; index++) {
        xsv_status status = xsv_dispatch(g_instance, g_dispatch_units);
        CHECK(status == XSV_OK, "dispatch returned %d", (int)status);
    }
    for (;;) {
        xsv_event event;
        memset(&event, 0, sizeof(event));
        event.header.size = sizeof(event);
        event.header.abi_version = xsv_abi_version();
        xsv_status status = xsv_next_event(g_instance, &event);
        if (status == XSV_AGAIN) {
            break;
        }
        CHECK(status == XSV_OK, "next_event returned %d", (int)status);
        record_event(&event);
    }
    struct pollfd ready = {.fd = xsv_poll_fd(g_instance), .events = POLLIN};
    return poll(&ready, 1, 0) > 0;
}

/* Pump once, then block briefly on the borrowed descriptor so the next
 * dispatch has work; the loop always makes progress without busy spinning. */
static void pump_wait(void)
{
    pump_host(NULL);
    struct pollfd poller = {.fd = xsv_poll_fd(g_instance), .events = POLLIN};
    poll(&poller, 1, 5);
}

/* ------------------------------------------------------------ client log */

static size_t read_log_at(const char *path, char *buffer, size_t capacity)
{
    FILE *file = fopen(path, "r");
    if (file == NULL) {
        return 0;
    }
    size_t got = fread(buffer, 1, capacity - 1, file);
    fclose(file);
    buffer[got] = '\0';
    return got;
}

/* The application log is one JSON object per line; the keys a check names are
 * unique per event, so a substring probe is the readable check. */
static int log_contains_at(const char *path, const char *pattern)
{
    char buffer[64 * 1024];
    if (read_log_at(path, buffer, sizeof(buffer)) == 0) {
        return 0;
    }
    return strstr(buffer, pattern) != NULL;
}

static int log_contains(const char *pattern)
{
    return log_contains_at(g_log_path, pattern);
}

static int log_uint_at(const char *path, const char *key, uint32_t *out)
{
    char buffer[64 * 1024];
    if (read_log_at(path, buffer, sizeof(buffer)) == 0) {
        return 0;
    }
    const char *found = strstr(buffer, key);
    if (found == NULL) {
        return 0;
    }
    *out = (uint32_t)strtoul(found + strlen(key), NULL, 10);
    return 1;
}

static void wait_for_log_at(const char *path, const char *pattern,
                            const char *description)
{
    uint64_t deadline = now_ms() + MAX_WAIT_MS;
    while (now_ms() < deadline) {
        if (log_contains_at(path, pattern)) {
            return;
        }
        pump_wait();
    }
    fail_line(__LINE__, "timed out waiting for %s (%s)", description, pattern);
}

static void wait_for_log(const char *pattern, const char *description)
{
    wait_for_log_at(g_log_path, pattern, description);
}

static int count_log(const char *pattern)
{
    char buffer[64 * 1024];
    if (read_log_at(g_log_path, buffer, sizeof(buffer)) == 0) {
        return 0;
    }
    int count = 0;
    for (const char *cursor = buffer; (cursor = strstr(cursor, pattern)) != NULL;
         cursor += strlen(pattern)) {
        count++;
    }
    return count;
}

/* Wait until the host has a mapped surface with exactly this rectangle. */
static struct surface_rect *wait_for_surface(int x, int y, uint32_t width,
                                             uint32_t height)
{
    uint64_t deadline = now_ms() + MAX_WAIT_MS;
    while (now_ms() < deadline) {
        struct surface_rect *surface = surface_by_rect(x, y, width, height);
        if (surface != NULL) {
            return surface;
        }
        pump_wait();
    }
    fail_line(__LINE__, "no surface at %d,%d %ux%u", x, y, width, height);
    return NULL;
}

/* ---------------------------------------------------------------- instance */

static xsv_status try_inject(uint32_t kind, int x, int y, uint32_t keycode)
{
    xsv_input input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = xsv_abi_version();
    input.kind = kind;
    input.x = x;
    input.y = y;
    input.keycode = keycode;
    input.time = now_ms();
    return xsv_inject_input(g_instance, &input);
}

static void inject(uint32_t kind, int x, int y, uint32_t keycode)
{
    xsv_status status = try_inject(kind, x, y, keycode);
    CHECK(status == XSV_OK, "inject kind %u returned %d", kind, (int)status);
    pump_host(NULL);
}

static void expect_exit(pid_t *child, const char *name)
{
    int status = 0;
    uint64_t deadline = now_ms() + MAX_WAIT_MS;
    while (now_ms() < deadline && *child != -1) {
        pump_wait();
        pid_t result = waitpid(*child, &status, WNOHANG);
        if (result == 0) {
            continue;
        }
        CHECK(result == *child, "waitpid %s: %s", name, strerror(errno));
        CHECK(WIFEXITED(status), "%s did not exit normally", name);
        CHECK(WEXITSTATUS(status) == 0, "%s exit status %d", name,
              WEXITSTATUS(status));
        *child = -1;
    }
    CHECK(*child == -1, "%s never exited", name);
}

/* -------------------------------------------------------------- the cases */

static void spawn_app(pid_t *child, const char *log, const char *main,
                      const char *dialog, const char *socket_path,
                      const char *cookie_hex);
static void spawn_shaped_app(pid_t *child, const char *log, const char *main,
                             const char *circle, const char *socket_path,
                             const char *cookie_hex);

static uint32_t g_main_xid;
static uint32_t g_protocols_atom;
static uint32_t g_delete_atom;

static void case_visible_windows__reach_the_host_with_their_declared_geometry(void)
{
    wait_for_log("\"event\":\"main_mapped\"", "the client's first map");
    wait_for_log("\"event\":\"dialog_mapped\"", "the open transient");
    wait_for_log("\"event\":\"delete_window_declared\"", "WM_DELETE_WINDOW");
    wait_for_log("\"event\":\"transient_for\"", "WM_TRANSIENT_FOR");
    struct surface_rect *main_surface =
        wait_for_surface(MAIN_X, MAIN_Y, MAIN_W, MAIN_H);
    g_main_surface = main_surface->id;
    wait_for_surface(DIALOG_X, DIALOG_Y, DIALOG_W, DIALOG_H);
}

static void case_root_child_resolution__names_the_visible_window_not_the_transient(void)
{
    CHECK(log_uint_at(g_log_path, "\"main\":", &g_main_xid) && g_main_xid != 0,
          "client main window id");
    CHECK(log_uint_at(g_log_path, "\"wm_protocols\":", &g_protocols_atom) &&
              g_protocols_atom != 0,
          "WM_PROTOCOLS atom");
    CHECK(log_uint_at(g_log_path, "\"wm_delete_window\":", &g_delete_atom) &&
              g_delete_atom != 0,
          "WM_DELETE_WINDOW atom");

    /* The identity the host acts on is resolved from the visible window, never
     * from the ABI: TranslateCoordinates names the root child at a root point. */
    uint32_t hit = host_xwm_child_at(g_xwm, MAIN_X + 4, MAIN_Y + 4);
    CHECK(hit == g_main_xid, "host resolved window %u, expected %u", hit,
          g_main_xid);
    uint32_t transient = host_xwm_child_at(g_xwm, DIALOG_X + 4, DIALOG_Y + 4);
    CHECK(transient != 0 && transient != g_main_xid,
          "host resolved the transient as %u", transient);
    CHECK(host_xwm_child_at(g_xwm, 4, ROOT_HEIGHT - 4) == 0,
          "an empty root point named a window");

    struct host_xwm_rect main_rect = {MAIN_X, MAIN_Y, MAIN_W, MAIN_H};
    CHECK(host_xwm_resolve(g_xwm, NULL, 0, &main_rect) == g_main_xid,
          "the unoccluded window did not resolve to its own XID");
}

static void case_nested_seat__delivers_one_event_per_injected_transition(void)
{
    inject(XSV_INPUT_ACTIVATE, MAIN_X + 4, MAIN_Y + 4, 0);
    wait_for_log("\"event\":\"focus_in\"", "nested focus");
    int keys_before = count_log("\"event\":\"key\"");
    inject(XSV_INPUT_KEY_PRESS, MAIN_X + 4, MAIN_Y + 4, 38);
    inject(XSV_INPUT_KEY_RELEASE, MAIN_X + 4, MAIN_Y + 4, 38);
    wait_for_log("\"event\":\"key\",\"kind\":\"release\"", "the injected key");
    int keys_after = count_log("\"event\":\"key\"");
    CHECK(keys_after - keys_before == 2, "one press/release delivered %d events",
          keys_after - keys_before);
}

/* The reviewer's case: another window covers the window a surface presents, so
 * a raw point probe names the cover.  Identification must still reach the
 * owned window and the operation must act on it, not on the cover. */
static void case_occlusion__resolves_the_owned_window_when_another_window_covers_it(void)
{
    spawn_app(&g_cover, g_cover_log_path, "80,120,240,200", NULL, g_socket_path,
              g_cookie_hex);
    /* The cover connects to the listener the parent still holds. */
    int client = accept(g_listener, NULL, NULL);
    CHECK(client >= 0, "accept cover: %s", strerror(errno));
    xsv_status status = xsv_adopt_client(g_instance, client);
    CHECK(status == XSV_OK, "adopt cover returned %d", (int)status);

    wait_for_log_at(g_cover_log_path, "\"event\":\"main_mapped\"",
                    "the cover's map");
    wait_for_surface(COVER_X, COVER_Y, COVER_W, COVER_H);
    uint32_t cover_xid = 0;
    CHECK(log_uint_at(g_cover_log_path, "\"main\":", &cover_xid) && cover_xid != 0,
          "cover window id");
    CHECK(cover_xid != g_main_xid, "the cover reused the main window id");

    /* A point probe inside the covered area names the cover: this is exactly
     * the identity the old centre-point resolution would have acted on. */
    uint32_t centre_hit =
        host_xwm_child_at(g_xwm, MAIN_X + MAIN_W / 2, MAIN_Y + MAIN_H / 2);
    CHECK(centre_hit == cover_xid,
          "the centre probe named %u, expected the cover %u", centre_hit,
          cover_xid);
    uint32_t corner_hit = host_xwm_child_at(g_xwm, MAIN_X + 1, MAIN_Y + 1);
    CHECK(corner_hit == cover_xid,
          "the covered corner named %u, expected the cover %u", corner_hit,
          cover_xid);

    struct host_xwm_rect cover_rect = {COVER_X, COVER_Y, COVER_W, COVER_H};
    struct host_xwm_rect main_rect = {MAIN_X, MAIN_Y, MAIN_W, MAIN_H};

    /* Without knowing what is stacked above, the only reachable hit is the
     * cover, whose geometry is not the target: the host must refuse rather
     * than operate on a window it cannot identify. */
    CHECK(host_xwm_resolve(g_xwm, NULL, 0, &main_rect) == 0,
          "the host accepted a hit whose geometry is not the target");

    /* With the surfaces stacked above it, the host skips the covered points and
     * resolves the window the surface presents. */
    uint32_t resolved = host_xwm_resolve(g_xwm, &cover_rect, 1, &main_rect);
    CHECK(resolved == g_main_xid, "occluded resolve returned %u, expected %u",
          resolved, g_main_xid);

    /* The operation then acts on that window and leaves the cover alone. */
    CHECK(host_xwm_resize(g_xwm, resolved, OCCLUDED_W, OCCLUDED_H),
          "ConfigureWindow on the occluded window failed");
    char pattern[160];
    snprintf(pattern, sizeof(pattern),
             "\"event\":\"configure_notify\",\"window\":%u,\"above\":", g_main_xid);
    wait_for_log(pattern, "the configure targeting the occluded window");
    snprintf(pattern, sizeof(pattern),
             "\"width\":%d,\"height\":%d}", OCCLUDED_W, OCCLUDED_H);
    wait_for_log(pattern, "the configured geometry of the occluded window");
    struct surface_rect *resized =
        wait_for_surface(MAIN_X, MAIN_Y, OCCLUDED_W, OCCLUDED_H);
    CHECK(resized->id == g_main_surface, "the resized surface is not the main one");
    CHECK(surface_by_rect(COVER_X, COVER_Y, COVER_W, COVER_H) != NULL,
          "the cover surface did not keep its geometry");
    snprintf(pattern, sizeof(pattern), "\"width\":%d", OCCLUDED_W);
    CHECK(!log_contains_at(g_cover_log_path, pattern),
          "the cover was resized instead of the intended window");

    /* Retire the cover so the later cases see the session they started with. */
    CHECK(host_xwm_request_close(g_xwm, cover_xid) == HOST_XWM_CLOSE_ROUTED,
          "the cover did not accept WM_DELETE_WINDOW");
    expect_exit(&g_cover, "the cover");
    uint64_t deadline = now_ms() + MAX_WAIT_MS;
    while (now_ms() < deadline &&
           surface_by_rect(COVER_X, COVER_Y, COVER_W, COVER_H) != NULL) {
        pump_wait();
    }
    CHECK(surface_by_rect(COVER_X, COVER_Y, COVER_W, COVER_H) == NULL,
          "the cover surface did not retire");
    CHECK(host_xwm_child_at(g_xwm, MAIN_X + 1, MAIN_Y + 1) == g_main_xid,
          "the main window is not back on top after the cover retired");
}

static void case_host_resize__delivers_configure_notify_to_the_visible_client(void)
{
    CHECK(host_xwm_resize(g_xwm, g_main_xid, RESIZED_W, RESIZED_H),
          "ConfigureWindow failed");
    wait_for_log("\"event\":\"configure_notify\"", "ConfigureNotify");
    char pattern[160];
    snprintf(pattern, sizeof(pattern),
             "\"event\":\"configure_notify\",\"window\":%u,\"above\":", g_main_xid);
    wait_for_log(pattern, "the configure targeting the window");
    snprintf(pattern, sizeof(pattern), "\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d}",
             MAIN_X, MAIN_Y, RESIZED_W, RESIZED_H);
    wait_for_log(pattern, "the configured geometry");
    wait_for_log("\"event\":\"repaint\"", "the client repaint");

    struct surface_rect *resized =
        wait_for_surface(MAIN_X, MAIN_Y, RESIZED_W, RESIZED_H);
    CHECK(resized->id == g_main_surface, "the resized surface is not the main one");
    CHECK(surface_by_rect(DIALOG_X, DIALOG_Y, DIALOG_W, DIALOG_H) != NULL,
          "the open transient moved with the resize");
    struct host_xwm_rect main_rect = {MAIN_X, MAIN_Y, RESIZED_W, RESIZED_H};
    CHECK(host_xwm_resolve(g_xwm, NULL, 0, &main_rect) == g_main_xid,
          "the resize changed the window identity");
}

/* The shaped window's bounding circle leaves every probe point (the four
 * inset corners and the centre) outside the shape, so the host must identify
 * it from the root tree and its geometry: focus, resize and close all act on
 * the window the surface presents. */
static void case_shaped_window__resolves_by_geometry_when_no_probe_point_hits(void)
{
    char circle[32];
    snprintf(circle, sizeof(circle), "%d,%d,%d", SHAPE_CIRCLE_X,
             SHAPE_CIRCLE_Y, SHAPE_CIRCLE_R);
    spawn_shaped_app(&g_shape, g_shape_log_path, "560,320,240,180", circle,
                     g_socket_path, g_cookie_hex);
    int client = accept(g_listener, NULL, NULL);
    CHECK(client >= 0, "accept shape: %s", strerror(errno));
    xsv_status status = xsv_adopt_client(g_instance, client);
    CHECK(status == XSV_OK, "adopt shape returned %d", (int)status);

    wait_for_log_at(g_shape_log_path, "\"event\":\"shape_applied\"",
                    "the shaped mask");
    wait_for_surface(SHAPE_X, SHAPE_Y, SHAPE_W, SHAPE_H);
    uint32_t shape_xid = 0;
    CHECK(log_uint_at(g_shape_log_path, "\"main\":", &shape_xid) &&
              shape_xid != 0,
          "shaped window id");

    /* All five probe points sit outside the bounding circle, so the point
     * probe cannot name this window. */
    int probes[5][2] = {
        {SHAPE_X + 1, SHAPE_Y + 1},
        {SHAPE_X + SHAPE_W - 2, SHAPE_Y + 1},
        {SHAPE_X + 1, SHAPE_Y + SHAPE_H - 2},
        {SHAPE_X + SHAPE_W - 2, SHAPE_Y + SHAPE_H - 2},
        {SHAPE_X + SHAPE_W / 2, SHAPE_Y + SHAPE_H / 2},
    };
    for (size_t index = 0; index < 5; index++) {
        CHECK(host_xwm_child_at(g_xwm, probes[index][0], probes[index][1]) == 0,
              "probe %zu named a window inside the shaped outline", index);
    }
    struct host_xwm_rect shaped_rect = {SHAPE_X, SHAPE_Y, SHAPE_W, SHAPE_H};
    uint32_t resolved = host_xwm_resolve(g_xwm, NULL, 0, &shaped_rect);
    CHECK(resolved == shape_xid, "shaped resolve returned %u, expected %u",
          resolved, shape_xid);
    CHECK(host_xwm_set_focus(g_xwm, resolved), "focus on the shaped window failed");
    CHECK(host_xwm_resize(g_xwm, resolved, SHAPE_RESIZE_W, SHAPE_RESIZE_H),
          "ConfigureWindow on the shaped window failed");
    char pattern[192];
    snprintf(pattern, sizeof(pattern),
             "\"event\":\"configure_notify\",\"window\":%u", shape_xid);
    wait_for_log_at(g_shape_log_path, pattern, "the shaped ConfigureNotify");
    snprintf(pattern, sizeof(pattern), "\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d}",
             SHAPE_X, SHAPE_Y, SHAPE_RESIZE_W, SHAPE_RESIZE_H);
    wait_for_log_at(g_shape_log_path, pattern, "the shaped configured geometry");
    wait_for_surface(SHAPE_X, SHAPE_Y, SHAPE_RESIZE_W, SHAPE_RESIZE_H);
    CHECK(host_xwm_request_close(g_xwm, resolved) == HOST_XWM_CLOSE_ROUTED,
          "the shaped window did not accept WM_DELETE_WINDOW");
    wait_for_log_at(g_shape_log_path, "\"event\":\"delete_window\"",
                    "the shaped WM_DELETE_WINDOW");
    wait_for_log_at(g_shape_log_path, "\"event\":\"normal_close\"",
                    "the shaped client's own exit path");
    expect_exit(&g_shape, "the shaped application");
    uint64_t deadline = now_ms() + MAX_WAIT_MS;
    while (now_ms() < deadline &&
           surface_by_rect(SHAPE_X, SHAPE_Y, SHAPE_RESIZE_W, SHAPE_RESIZE_H) !=
               NULL) {
        pump_wait();
    }
    CHECK(surface_by_rect(SHAPE_X, SHAPE_Y, SHAPE_RESIZE_W, SHAPE_RESIZE_H) == NULL,
          "the shaped window surface did not retire");
}

static void case_bounded_backlog__keeps_host_operations_and_the_loop_alive(void)
{
    CHECK(g_backlog != NULL, "the backlog connection is missing");
    uint8_t request[12];
    memset(request, 0, sizeof(request));
    /* ChangeWindowAttributes on the root with an empty mask: valid requests
     * that change nothing, so the queue only delays later work. */
    request[0] = 2;
    host_x11_put16(request + 2, 3);
    host_x11_put32(request + 4, host_x11_root(g_backlog));
    host_x11_put32(request + 8, 0);
    for (int index = 0; index < BACKLOG_REQUESTS; index++) {
        CHECK(host_x11_send(g_backlog, request, sizeof(request)) != 0,
              "backlog write %d failed", index);
    }

    /* One dispatch unit per pump is the shipped main loop's fairness budget.
     * Without a progress signal the bridge's reply trails the whole backlog, its
     * retry allowance drains, and the connection is marked broken. */
    g_dispatch_units = 1;
    /* Let the server read the queued bytes into its decoded backlog: the
     * socket buffer alone would be drained by the read pass, not the queue. */
    for (int index = 0; index < 8; index++) {
        pump_host(NULL);
    }
    /* QueryTree/TranslateCoordinates need a reply, so the bridge itself has to
     * finish the round trip while the backlog is still queued. */
    uint32_t hit = host_xwm_child_at(g_xwm, MAIN_X + 1, MAIN_Y + 1);
    CHECK(hit == g_main_xid, "the query behind the backlog returned %u", hit);
    g_dispatch_units = DISPATCH_UNITS;

    /* The bridge answers again.  A size no earlier case used must publish its
     * own ConfigureNotify, move the same surface, and present a later frame;
     * reusing an old geometry would let a dropped resize pass. */
    char configure[192];
    snprintf(configure, sizeof(configure),
             "\"event\":\"configure_notify\",\"window\":%u", g_main_xid);
    int configures_before = count_log(configure);
    uint64_t frames_before = g_frames;
    CHECK(host_xwm_resize(g_xwm, g_main_xid, BACKLOG_W, BACKLOG_H),
          "the host connection stopped answering after the backlog");
    char pattern[192];
    snprintf(pattern, sizeof(pattern), "\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d}",
             MAIN_X, MAIN_Y, BACKLOG_W, BACKLOG_H);
    wait_for_log(pattern, "the post-backlog configure geometry");
    CHECK(count_log(configure) > configures_before,
          "the post-backlog resize published no new ConfigureNotify");
    struct surface_rect *surface =
        wait_for_surface(MAIN_X, MAIN_Y, BACKLOG_W, BACKLOG_H);
    CHECK(surface->id == g_main_surface,
          "the post-backlog surface is not the main one");
    CHECK(g_frames > frames_before,
          "no frame followed the post-backlog resize");

    /* Leave the geometry the retirement case checks. */
    CHECK(host_xwm_resize(g_xwm, g_main_xid, RESIZED_W, RESIZED_H),
          "the restore resize failed");
    wait_for_surface(MAIN_X, MAIN_Y, RESIZED_W, RESIZED_H);
}

static void case_host_close__routes_wm_delete_window_to_the_declaring_client(void)
{
    enum host_xwm_close outcome = host_xwm_request_close(g_xwm, g_main_xid);
    CHECK(outcome == HOST_XWM_CLOSE_ROUTED, "close outcome %d", (int)outcome);
    wait_for_log("\"event\":\"client_message\"", "the ClientMessage");
    char message[192];
    snprintf(message, sizeof(message),
             "\"event\":\"client_message\",\"synthetic\":true,\"format\":32,"
             "\"window\":%u,\"type\":%u,\"data0\":%u,\"data1\":0}", g_main_xid,
             g_protocols_atom, g_delete_atom);
    CHECK(log_contains(message), "ClientMessage payload mismatch: %s", message);
    wait_for_log("\"event\":\"delete_window\"", "WM_DELETE_WINDOW delivery");
    wait_for_log("\"event\":\"normal_close\"", "the client's own exit path");
    expect_exit(&g_child, "the application under test");
}

static void case_retirement__leaves_a_stable_root_and_no_retained_grab(void)
{
    uint64_t deadline = now_ms() + MAX_WAIT_MS;
    while (now_ms() < deadline &&
           (surface_by_rect(MAIN_X, MAIN_Y, RESIZED_W, RESIZED_H) != NULL ||
            surface_by_rect(DIALOG_X, DIALOG_Y, DIALOG_W, DIALOG_H) != NULL)) {
        pump_wait();
    }
    CHECK(surface_by_rect(MAIN_X, MAIN_Y, RESIZED_W, RESIZED_H) == NULL,
          "the closed window surface did not retire");
    CHECK(surface_by_rect(DIALOG_X, DIALOG_Y, DIALOG_W, DIALOG_H) == NULL,
          "the closed transient surface did not retire");
    CHECK(g_destroys >= 3, "only %d surfaces retired", (int)g_destroys);
    CHECK(host_xwm_child_at(g_xwm, MAIN_X + 4, MAIN_Y + 4) == 0,
          "the retired window is still a root child");
    CHECK(host_xwm_child_at(g_xwm, DIALOG_X + 4, DIALOG_Y + 4) == 0,
          "the retired transient is still a root child");
    CHECK(host_xwm_request_close(g_xwm, g_main_xid) == HOST_XWM_CLOSE_FAILED,
          "a retired window still answered a close");

    /* The root is unchanged and the closed session stops producing surfaces,
     * so nothing of it survives on the host side. */
    CHECK(host_xwm_root(g_xwm) != 0, "the host lost the root window");
    size_t surfaces_at_retirement = g_surface_count;
    for (int index = 0; index < 8; index++) {
        pump_wait();
    }
    CHECK(g_surface_count == surfaces_at_retirement,
          "the closed session produced %d more surfaces",
          (int)(g_surface_count - surfaces_at_retirement));

    /* No retained grab: the seat returns to its live destination, and a later
     * pointer transition finds it inactive instead of acting on the dead one. */
    inject(XSV_INPUT_DEACTIVATE, MAIN_X + 4, MAIN_Y + 4, 0);
    CHECK(try_inject(XSV_INPUT_BUTTON_PRESS, MAIN_X + 4, MAIN_Y + 4, 0) ==
              XSV_BUSY,
          "the seat kept its grab after the session retired");
}

static void run_case(const char *name, void (*body)(void))
{
    g_case = name;
    printf("CASE %s\n", name);
    fflush(stdout);
    body();
}

/* ---------------------------------------------------------------- session */

static void spawn_app(pid_t *child, const char *log, const char *main,
                      const char *dialog, const char *socket_path,
                      const char *cookie_hex)
{
    *child = fork();
    CHECK(*child >= 0, "fork: %s", strerror(errno));
    if (*child != 0) {
        return;
    }
    char *argv[] = {"./x11-app",
                    "--socket", (char *)socket_path,
                    "--cookie", (char *)cookie_hex,
                    "--log", (char *)log,
                    "--main", (char *)main,
                    "--no-popup",
                    "--protocols", "delete-window",
                    "--dialog", (char *)(dialog != NULL ? dialog : "0,0,0,0"),
                    "--exit-after-ms", "20000",
                    NULL};
    execv(argv[0], argv);
    _exit(127);
}

static void spawn_shaped_app(pid_t *child, const char *log, const char *main,
                             const char *circle, const char *socket_path,
                             const char *cookie_hex)
{
    *child = fork();
    CHECK(*child >= 0, "fork shape: %s", strerror(errno));
    if (*child != 0) {
        return;
    }
    char *argv[] = {"./x11-app",
                    "--socket", (char *)socket_path,
                    "--cookie", (char *)cookie_hex,
                    "--log", (char *)log,
                    "--main", (char *)main,
                    "--no-popup",
                    "--protocols", "delete-window",
                    "--dialog", "0,0,0,0",
                    "--main-shape-circle", (char *)circle,
                    "--exit-after-ms", "20000",
                    NULL};
    execv(argv[0], argv);
    _exit(127);
}

static void run_scenario(const char *socket_path, const char *cookie_hex)
{
    g_socket_path = socket_path;
    g_cookie_hex = cookie_hex;
    unlink(socket_path);
    g_listener = socket(AF_UNIX, SOCK_STREAM, 0);
    CHECK(g_listener >= 0, "socket: %s", strerror(errno));
    struct sockaddr_un address;
    memset(&address, 0, sizeof(address));
    address.sun_family = AF_UNIX;
    snprintf(address.sun_path, sizeof(address.sun_path), "%s", socket_path);
    CHECK(bind(g_listener, (struct sockaddr *)&address, sizeof(address)) == 0,
          "bind: %s", strerror(errno));
    CHECK(listen(g_listener, 4) == 0, "listen: %s", strerror(errno));

    const char *cookie = "host-window-operations";
    xsv_config config;
    memset(&config, 0, sizeof(config));
    config.size = XSV_CONFIG_V2_BYTES;
    config.abi_version = XSV_CONFIG_VERSION_EXTENSIONS;
    config.root_width = ROOT_WIDTH;
    config.root_height = ROOT_HEIGHT;
    config.max_clients = 4;
    config.max_request_units = 4096;
    config.max_pixmap_bytes = 32 * 1024 * 1024;
    config.max_surfaces = 8;
    config.frame_credit = 2;
    config.max_leases = 32;
    config.max_queued_input = 8;
    config.max_output_bytes = 512 * 1024;
    config.cookie = (const uint8_t *)cookie;
    config.cookie_len = strlen(cookie);
    config.enabled_extensions = XSV_EXTENSION_SHAPE;

    xsv_status status = xsv_create(&config, &g_instance);
    CHECK(status == XSV_OK, "xsv_create returned %d", (int)status);

    /* The application under test: mapped window, open transient, and the
     * ICCCM close protocol declared. */
    spawn_app(&g_child, g_log_path, "80,120,320,240", "560,120,160,120",
              socket_path, cookie_hex);
    int client = accept(g_listener, NULL, NULL);
    CHECK(client >= 0, "accept: %s", strerror(errno));
    status = xsv_adopt_client(g_instance, client);
    CHECK(status == XSV_OK, "adopt returned %d", (int)status);

    /* A second application stream queues ordinary requests.  It is adopted
     * before the host bridge so its client id sorts first: one dispatch step
     * then serves it before the bridge's own round trip. */
    int backlog[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, backlog) == 0, "socketpair: %s",
          strerror(errno));
    int backlog_buffer = 4 * 1024 * 1024;
    CHECK(setsockopt(backlog[1], SOL_SOCKET, SO_SNDBUF, &backlog_buffer,
                     sizeof(backlog_buffer)) == 0,
          "backlog send buffer: %s", strerror(errno));
    status = xsv_adopt_client(g_instance, backlog[0]);
    CHECK(status == XSV_OK, "adopt backlog returned %d", (int)status);
    g_backlog = host_x11_open(backlog[1], (const uint8_t *)cookie, strlen(cookie),
                              pump_host, NULL);
    CHECK(g_backlog != NULL, "the backlog connection failed");

    /* The host's own authenticated connection: the peer end is adopted by the
     * library, the shipped module speaks X11 on this end. */
    int pair[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0, "socketpair: %s",
          strerror(errno));
    status = xsv_adopt_client(g_instance, pair[0]);
    CHECK(status == XSV_OK, "adopt host returned %d", (int)status);
    g_xwm = host_xwm_open(pair[1], (const uint8_t *)cookie, strlen(cookie),
                          pump_host, NULL);
    CHECK(g_xwm != NULL, "host X11 connection failed");

    run_case("visible_windows__reach_the_host_with_their_declared_geometry",
             case_visible_windows__reach_the_host_with_their_declared_geometry);
    run_case("root_child_resolution__names_the_visible_window_not_the_transient",
             case_root_child_resolution__names_the_visible_window_not_the_transient);
    run_case("nested_seat__delivers_one_event_per_injected_transition",
             case_nested_seat__delivers_one_event_per_injected_transition);
    run_case("occlusion__resolves_the_owned_window_when_another_window_covers_it",
             case_occlusion__resolves_the_owned_window_when_another_window_covers_it);
    run_case("host_resize__delivers_configure_notify_to_the_visible_client",
             case_host_resize__delivers_configure_notify_to_the_visible_client);
    run_case("shaped_window__resolves_by_geometry_when_no_probe_point_hits",
             case_shaped_window__resolves_by_geometry_when_no_probe_point_hits);
    run_case("bounded_backlog__keeps_host_operations_and_the_loop_alive",
             case_bounded_backlog__keeps_host_operations_and_the_loop_alive);
    run_case("host_close__routes_wm_delete_window_to_the_declaring_client",
             case_host_close__routes_wm_delete_window_to_the_declaring_client);
    run_case("retirement__leaves_a_stable_root_and_no_retained_grab",
             case_retirement__leaves_a_stable_root_and_no_retained_grab);

    host_xwm_close(g_xwm);
    g_xwm = NULL;
    host_x11_close(g_backlog);
    g_backlog = NULL;
    close(g_listener);
    g_listener = -1;
    unlink(socket_path);
    status = xsv_stop(g_instance);
    CHECK(status == XSV_OK, "stop returned %d", (int)status);
    status = xsv_destroy(g_instance);
    CHECK(status == XSV_OK, "destroy returned %d", (int)status);
    g_instance = NULL;
}

int main(int argc, char **argv)
{
    CHECK(argc == 4, "usage: %s <x11-app> <log path> <cover log path>", argv[0]);
    (void)argv[1];
    g_log_path = argv[2];
    g_cover_log_path = argv[3];
    g_shape_log_path = "x11-shape.jsonl";
    unlink(g_log_path);
    unlink(g_cover_log_path);
    unlink(g_shape_log_path);

    char cookie_hex[64];
    const char *cookie = "host-window-operations";
    for (size_t index = 0; index < strlen(cookie); index++) {
        sprintf(cookie_hex + index * 2, "%02x", (unsigned char)cookie[index]);
    }
    cookie_hex[strlen(cookie) * 2] = '\0';

    run_scenario("host-window-operations.sock", cookie_hex);
    printf("PASS " SCENARIO "\n");
    return 0;
}
