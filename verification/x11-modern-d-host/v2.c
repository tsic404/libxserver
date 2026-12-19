/*
 * X01/X02/X04 D host, v2 build.
 *
 * Targets the candidate package: it links the installed /usr/lib/libxserver.so
 * and includes the installed /usr/include/libxserver/libxserver.h.  The v2
 * configuration is the fixed D record; the profile set is discovered from the
 * observable endpoints exactly as the design defines them.
 *
 * Usage: ./v2
 *        ./v2 --negative-live-exit-check
 *        ./v2 --first-cookie-id
 *
 * The negative mode leaves a present but zero-item _NET_CLIENT_LIST and runs
 * the same deletion assertion the orderly-stop check uses; it must fail.
 * --first-cookie-id starts one instance and prints a non-reversible
 * fingerprint of its cookie for comparing independent launches.
 */
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <unistd.h>

#include <libxserver.h>

#include "common.h"

#define PROFILES_CORE_XWM 0x3ull
/* core_modern | xwm_icccm_ewmh | render_argb; GPU profiles stay off so the
 * ARGB top-level uses the software FRAME path. */
#define PROFILES_WITH_ARGB 0x7ull
#define PROTECTED_COUNT 7
#define ARGB_WINDOW_WIDTH 32u
#define ARGB_WINDOW_HEIGHT 32u

static xsv_instance *g_instance;

typedef struct {
    uint32_t window;
    uint32_t window_width;
    uint32_t window_height;
    int saw_upsert;
    int saw_frame;
    uint64_t upsert_instance_generation;
    uint64_t upsert_object_id;
    uint64_t upsert_object_generation;
} argb_probe;

static argb_probe g_argb;

static void drain_events(void)
{
    for (;;) {
        xsv_event_v2 event;
        memset(&event, 0, sizeof(event));
        event.size = sizeof(event);
        event.abi_version = 2;
        xsv_status_v2 status = xsv_next_event_v2(g_instance, &event);
        if (status == XSV_V2_AGAIN) {
            return;
        }
        if (status != XSV_V2_OK) {
            x_fail("next_event_v2 returned %d", (int)status);
        }
    }
}

static void pump(void)
{
    for (int i = 0; i < 8; i++) {
        if (xsv_dispatch(g_instance, 4096) != XSV_OK) {
            break;
        }
    }
    drain_events();
}

static void idle_pump(int rounds)
{
    for (int i = 0; i < rounds; i++) {
        xsv_dispatch(g_instance, 4096);
        drain_events();
        usleep(1000);
    }
}

static void fresh_cookie(uint8_t cookie[32])
{
    size_t filled = 0;
    while (filled < 32) {
        ssize_t got = getrandom(cookie + filled, 32 - filled, 0);
        if (got < 0 && errno == EINTR) {
            continue;
        }
        if (got <= 0) {
            break;
        }
        filled += (size_t)got;
    }
    if (filled == 32) {
        return;
    }
    int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        x_fail("no OS random source for the 32-byte cookie");
    }
    while (filled < 32) {
        ssize_t got = read(fd, cookie + filled, 32 - filled);
        if (got <= 0) {
            close(fd);
            x_fail("short read from /dev/urandom");
        }
        filled += (size_t)got;
    }
    close(fd);
}

/* Stable non-reversible fingerprint of a cookie, for comparing the first
 * instance across independent launches without printing the cookie bytes. */
static unsigned long long cookie_id(const uint8_t cookie[32])
{
    unsigned long long hash = 1469598103934665603ull;
    for (size_t i = 0; i < 32; i++) {
        hash ^= cookie[i];
        hash *= 1099511628211ull;
    }
    return hash;
}

static xsv_status_v2 create_v2(uint64_t profiles, const uint8_t *cookie)
{
    xsv_config_v2 config;
    memset(&config, 0, sizeof(config));
    config.size = sizeof(config);
    config.abi_version = 2;
    config.flags = 0;
    config.root_width = 1024;
    config.root_height = 768;
    config.root_width_mm = 0;
    config.root_height_mm = 0;
    config.max_clients = 8;
    config.max_windows = 256;
    config.max_pixmaps = 256;
    config.max_bytes = 16777216;
    config.max_pending_events = 256;
    config.max_fds = 32;
    config.max_xwm_resources = 64;
    config.max_request_units = 4096;
    config.max_output_bytes = 262144;
    config.max_queued_input = 64;
    config.cookie_len = 32;
    config.format_count = 0;
    config.reserved = 0;
    config.enabled_profiles = profiles;
    config.max_buffer_bytes = 16777216;
    config.cookie = cookie;
    config.formats = NULL;
    g_instance = NULL;
    return xsv_create_v2(&config, &g_instance);
}

static void adopt_and_setup(int role, xconn *client, const uint8_t *cookie,
                            int as_xwm)
{
    int client_fd = -1;
    int server_fd = x_socketpair(&client_fd);
    xsv_status_v2 status = xsv_adopt_client_v2(g_instance, server_fd, (uint32_t)role);
    if (status != XSV_V2_OK) {
        x_fail("xsv_adopt_client_v2(role=%d) returned %d", role, (int)status);
    }
    int setup = as_xwm
        ? x_setup(client, client_fd, 0, NULL, 0, NULL, 0)
        : x_setup(client, client_fd, 0, (const uint8_t *)"MIT-MAGIC-COOKIE-1", 18,
                  cookie, 32);
    if (setup != 1) {
        x_fail("Setup on role %d failed with status %d", role, setup);
    }
}

static int list_contains(xconn *client, const char *wanted)
{
    char names[4096];
    int count = x_list_extensions(client, names, sizeof(names));
    const char *cursor = names;
    for (int index = 0; index < count; index++) {
        if (strcmp(cursor, wanted) == 0) {
            return 1;
        }
        cursor += strlen(cursor) + 1;
    }
    return 0;
}

static void open_xwm_pair(const uint8_t cookie[32], xconn *xwm, xconn *app,
                          uint32_t protected_atoms[PROTECTED_COUNT],
                          uint32_t *wm_s0, uint32_t *cm_s0, uint32_t *atom_type)
{
    static const char *protected_names[PROTECTED_COUNT] = {
        "_NET_SUPPORTING_WM_CHECK", "_NET_SUPPORTED",   "_NET_CLIENT_LIST",
        "_NET_CLIENT_LIST_STACKING", "_NET_ACTIVE_WINDOW",
        "_NET_CURRENT_DESKTOP",     "_NET_NUMBER_OF_DESKTOPS",
    };
    if (create_v2(PROFILES_CORE_XWM, cookie) != XSV_V2_OK) {
        x_fail("xsv_create_v2 with the fixed D config failed");
    }
    adopt_and_setup(XSV_CLIENT_XWM, xwm, cookie, 1);
    adopt_and_setup(XSV_CLIENT_APPLICATION, app, cookie, 0);
    *wm_s0 = x_intern(app, "WM_S0");
    *cm_s0 = x_intern(app, "_NET_WM_CM_S0");
    *atom_type = x_intern(app, "ATOM");
    for (int i = 0; i < PROTECTED_COUNT; i++) {
        protected_atoms[i] = x_intern(app, protected_names[i]);
    }
}

static void own_root(xconn *xwm, const xconn *app, uint32_t wm_s0, uint32_t cm_s0,
                     const uint32_t protected_atoms[PROTECTED_COUNT],
                     uint32_t atom_type)
{
    x_set_selection_owner(xwm, app->root, wm_s0);
    x_set_selection_owner(xwm, app->root, cm_s0);
    for (int i = 0; i < PROTECTED_COUNT; i++) {
        x_change_property32(xwm, app->root, protected_atoms[i], atom_type, 1);
    }
    x_change_event_mask(xwm, app->root, X_SUBSTRUCTURE_NOTIFY | X_SUBSTRUCTURE_REDIRECT);
}

static int property_active(const xproperty *property)
{
    return property->present && property->format == 32 && property->items == 1 &&
           property->value == 1;
}

static void require_property_deleted(xconn *client, uint32_t root, uint32_t atom)
{
    xproperty property;
    x_get_property(client, root, atom, &property);
    if (property.present) {
        x_fail("property 0x%x survived the XWM stop (type=%u format=%u items=%u)",
               atom, property.type, property.format, property.items);
    }
}

static void require_xwm_cleanup(xconn *app, uint32_t wm_s0, uint32_t cm_s0,
                                const uint32_t protected_atoms[PROTECTED_COUNT])
{
    if (x_get_selection_owner(app, wm_s0) != 0 ||
        x_get_selection_owner(app, cm_s0) != 0) {
        x_fail("WM_S0/_NET_WM_CM_S0 ownership survived the XWM stop");
    }
    for (int i = 0; i < PROTECTED_COUNT; i++) {
        require_property_deleted(app, app->root, protected_atoms[i]);
    }
    uint32_t masks = x_all_event_masks(app, app->root);
    if ((masks & (X_SUBSTRUCTURE_REDIRECT | X_SUBSTRUCTURE_NOTIFY)) != 0) {
        x_fail("root SubstructureRedirect survived the XWM stop");
    }
}

static void accept_argb_map_request(const xsv_event_v2 *event)
{
    const xsv_window_request_v2 *request = &event->payload.window_request;
    uint32_t request_kind = request->request_kind;
    uint64_t instance_generation = request->instance_generation;
    uint64_t request_id = request->request_id;
    uint64_t window_generation = request->window_generation;
    uint32_t xid = request->xid;
    int32_t x = request->x;
    int32_t y = request->y;
    uint32_t width = request->width;
    uint32_t height = request->height;
    if (request_kind != XSV_REQUEST_MAP) {
        x_fail("X04 window request kind %u, want map (%u)", request_kind,
               XSV_REQUEST_MAP);
    }
    xsv_window_result_v2 result;
    memset(&result, 0, sizeof(result));
    result.size = sizeof(result);
    result.abi_version = XSV_ABI_VERSION_V2;
    result.decision = XSV_DECISION_ACCEPT;
    result.instance_generation = instance_generation;
    result.request_id = request_id;
    result.window_generation = window_generation;
    result.xid = xid;
    result.x = x;
    result.y = y;
    result.width = width;
    result.height = height;
    xsv_status_v2 status = xsv_resolve_window_v2(g_instance, &result);
    if (status != XSV_V2_OK) {
        x_fail("xsv_resolve_window_v2(map xid=0x%x) returned %d", xid,
               (int)status);
    }
    printf("OBSERVED x04-v2-window-request: kind=map xid=0x%x %ux%u decision=accept\n",
           xid, width, height);
}

static void record_argb_upsert(const xsv_event_v2 *event)
{
    const xsv_surface_upsert_v2 *upsert = &event->payload.surface_upsert;
    if (event->xid != g_argb.window || g_argb.saw_upsert) {
        return;
    }
    if (event->object_id == 0) {
        x_fail("X04 UPSERT for top-level 0x%x reports surface 0", event->xid);
    }
    if (upsert->width != g_argb.window_width ||
        upsert->height != g_argb.window_height) {
        x_fail("X04 UPSERT %ux%u does not match the created window %ux%u",
               upsert->width, upsert->height, g_argb.window_width,
               g_argb.window_height);
    }
    g_argb.saw_upsert = 1;
    g_argb.upsert_instance_generation = event->instance_generation;
    g_argb.upsert_object_id = event->object_id;
    g_argb.upsert_object_generation = event->object_generation;
    printf("OBSERVED x04-v2-upsert: xid=0x%x surface=%llu generation=%llu %ux%u\n",
           event->xid, (unsigned long long)event->object_id,
           (unsigned long long)event->object_generation, upsert->width,
           upsert->height);
}

static void check_argb_frame(const xsv_event_v2 *event)
{
    const xsv_frame_descriptor_v2 *frame = &event->payload.frame;
    if (event->flags != 0 || event->request_id != 0 ||
        event->status != XSV_V2_OK || event->fd_count != 0) {
        x_fail("X04 FRAME header flags=%u request_id=%llu status=%u fd_count=%u",
               event->flags, (unsigned long long)event->request_id,
               event->status, event->fd_count);
    }
    if (event->xid != g_argb.window) {
        x_fail("X04 FRAME xid 0x%x, want top-level 0x%x", event->xid,
               g_argb.window);
    }
    if (event->instance_generation != g_argb.upsert_instance_generation) {
        x_fail("X04 FRAME instance generation %llu does not match the UPSERT %llu",
               (unsigned long long)event->instance_generation,
               (unsigned long long)g_argb.upsert_instance_generation);
    }
    if (event->object_id != g_argb.upsert_object_id ||
        event->object_generation != g_argb.upsert_object_generation) {
        x_fail("X04 FRAME surface %llu/%llu does not match the UPSERT %llu/%llu",
               (unsigned long long)event->object_id,
               (unsigned long long)event->object_generation,
               (unsigned long long)g_argb.upsert_object_id,
               (unsigned long long)g_argb.upsert_object_generation);
    }
    if (frame->size != sizeof(*frame)) {
        x_fail("X04 FRAME descriptor size %u, want %zu", frame->size,
               sizeof(*frame));
    }
    if (frame->abi_version != XSV_ABI_VERSION_V2) {
        x_fail("X04 FRAME descriptor abi_version %u, want %u",
               frame->abi_version, XSV_ABI_VERSION_V2);
    }
    if (frame->reserved != 0) {
        x_fail("X04 FRAME descriptor reserved %u, want 0", frame->reserved);
    }
    if (frame->format != XSV_FORMAT_V2_ARGB8888) {
        x_fail("X04 FRAME format %u, want ARGB8888 (%u)", frame->format,
               XSV_FORMAT_V2_ARGB8888);
    }
    if (frame->width != g_argb.window_width ||
        frame->height != g_argb.window_height) {
        x_fail("X04 FRAME %ux%u does not match the created window %ux%u",
               frame->width, frame->height, g_argb.window_width,
               g_argb.window_height);
    }
    if (frame->stride_bytes != frame->width * 4u) {
        x_fail("X04 FRAME stride %u, want %u", frame->stride_bytes,
               frame->width * 4u);
    }
    if (frame->byte_len != (uint64_t)frame->stride_bytes * frame->height) {
        x_fail("X04 FRAME byte_len %llu, want %llu",
               (unsigned long long)frame->byte_len,
               (unsigned long long)((uint64_t)frame->stride_bytes *
                                    frame->height));
    }
    if (frame->pixels == NULL) {
        x_fail("X04 FRAME pixels pointer is null");
    }
    if (frame->token == 0) {
        x_fail("X04 FRAME token is zero");
    }
    if (frame->damage_count == 0) {
        x_fail("X04 first FRAME carries no damage");
    }
    if (frame->damage == NULL) {
        x_fail("X04 FRAME damage pointer is null with damage_count %u",
               frame->damage_count);
    }
    size_t expected_payload =
        sizeof(*frame) + (size_t)frame->damage_count * sizeof(xsv_damage_rect_v2);
    if ((size_t)event->payload_size != expected_payload) {
        x_fail("X04 FRAME payload_size %u, want %zu", event->payload_size,
               expected_payload);
    }
    for (uint32_t index = 0; index < frame->damage_count; index++) {
        const xsv_damage_rect_v2 *rect = &frame->damage[index];
        if (rect->width == 0 || rect->height == 0 ||
            (uint64_t)rect->x + rect->width > frame->width ||
            (uint64_t)rect->y + rect->height > frame->height) {
            x_fail("X04 FRAME damage[%u] %u,%u %ux%u exceeds %ux%u", index,
                   rect->x, rect->y, rect->width, rect->height, frame->width,
                   frame->height);
        }
    }
    uint32_t format = frame->format;
    uint32_t width = frame->width;
    uint32_t height = frame->height;
    uint32_t stride = frame->stride_bytes;
    uint64_t byte_len = frame->byte_len;
    uint32_t damage_count = frame->damage_count;
    uint32_t fd_count = event->fd_count;
    uint64_t token = frame->token;
    xsv_status_v2 token_status =
        xsv_buffer_done_v2(g_instance, token, XSV_BUFFER_DROPPED, -1);
    if (token_status != XSV_V2_OK) {
        x_fail("xsv_buffer_done_v2(FRAME token %llu) returned %d, want XSV_V2_OK",
               (unsigned long long)token, (int)token_status);
    }
    g_argb.saw_frame = 1;
    printf("PASS x04-v2-frame: format=%u %ux%u stride=%u byte_len=%llu "
           "fd_count=%u damage=%u token=XSV_V2_OK\n",
           format, width, height, stride, (unsigned long long)byte_len,
           fd_count, damage_count);
}

static void handle_argb_event(const xsv_event_v2 *event)
{
    switch (event->tag) {
    case XSV_EVENT_V2_WINDOW_REQUEST:
        accept_argb_map_request(event);
        break;
    case XSV_EVENT_V2_SURFACE_UPSERT:
        record_argb_upsert(event);
        break;
    case XSV_EVENT_V2_FRAME:
        if (event->xid != g_argb.window) {
            break;
        }
        if (!g_argb.saw_upsert) {
            x_fail("X04 FRAME arrived before the depth-32 surface's SURFACE_UPSERT");
        }
        check_argb_frame(event);
        break;
    default:
        break;
    }
}

static void pump_argb_events(void)
{
    for (int i = 0; i < 8; i++) {
        if (xsv_dispatch(g_instance, 4096) != XSV_OK) {
            break;
        }
    }
    for (;;) {
        xsv_event_v2 event;
        memset(&event, 0, sizeof(event));
        event.size = sizeof(event);
        event.abi_version = 2;
        xsv_status_v2 status = xsv_next_event_v2(g_instance, &event);
        if (status == XSV_V2_AGAIN) {
            return;
        }
        if (status != XSV_V2_OK) {
            x_fail("next_event_v2 returned %d", (int)status);
        }
        handle_argb_event(&event);
    }
}

static void run_argb_frame_check(const uint8_t cookie[32])
{
    xsv_status_v2 status = create_v2(PROFILES_WITH_ARGB, cookie);
    if (status != XSV_V2_OK) {
        x_fail("xsv_create_v2(render_argb, GPU profiles off) returned %d",
               (int)status);
    }
    printf("OBSERVED x04-v2-profiles: enabled_profiles=0x%llx render_argb=on "
           "dri3_dmabuf=off present_timeline=off\n",
           (unsigned long long)PROFILES_WITH_ARGB);

    memset(&g_argb, 0, sizeof(g_argb));
    x_set_pump(pump_argb_events);
    xconn app;
    adopt_and_setup(XSV_CLIENT_APPLICATION, &app, cookie, 0);
    printf("PASS x04-v2-app-setup: cookie-authenticated application endpoint\n");

    const xvisual *visual = &app.depth32_visual;
    if (!visual->present) {
        x_fail("Setup reply advertised no depth-32 visual for the ARGB instance");
    }
    if (visual->visual_class != 4 || visual->bits_per_rgb != 8 ||
        visual->entries != 256 || visual->red_mask != 0x00ff0000u ||
        visual->green_mask != 0x0000ff00u ||
        visual->blue_mask != 0x000000ffu ||
        visual->alpha_mask != 0xff000000u) {
        x_fail("depth-32 Setup visual id=0x%x class=%u bits=%u entries=%u "
               "R=0x%08x G=0x%08x B=0x%08x A=0x%08x is not the X04 ARGB visual",
               visual->id, visual->visual_class, visual->bits_per_rgb,
               visual->entries, visual->red_mask, visual->green_mask,
               visual->blue_mask, visual->alpha_mask);
    }
    printf("OBSERVED x04-v2-argb-visual: depth=32 id=0x%x class=%u "
           "bits_per_rgb=%u entries=%u R=0x%08x G=0x%08x B=0x%08x A=0x%08x\n",
           visual->id, visual->visual_class, visual->bits_per_rgb,
           visual->entries, visual->red_mask, visual->green_mask,
           visual->blue_mask, visual->alpha_mask);

    uint32_t colormap = app.base | 2;
    uint32_t window = app.base | 1;
    g_argb.window = window;
    g_argb.window_width = ARGB_WINDOW_WIDTH;
    g_argb.window_height = ARGB_WINDOW_HEIGHT;
    x_create_colormap(&app, colormap, app.root, visual->id);
    x_create_window_with_colormap(&app, window, app.root, 32, 0, 0,
                                  g_argb.window_width, g_argb.window_height,
                                  visual->id, colormap);
    /* A round trip surfaces any CreateColormap/CreateWindow X error before
     * the map request would otherwise just produce no frame. */
    (void)x_get_input_focus(&app);
    x_map_window(&app, window);
    for (int round = 0; round < 200 && !g_argb.saw_frame; round++) {
        pump_argb_events();
        if (!g_argb.saw_frame) {
            usleep(1000);
        }
    }
    if (!g_argb.saw_frame) {
        x_fail("no X04 v2 FRAME arrived for the mapped depth-32 ARGB top-level");
    }
    close(app.fd);
    if (xsv_stop(g_instance) != XSV_OK || xsv_destroy(g_instance) != XSV_OK) {
        x_fail("teardown failed after the X04 v2 frame");
    }
}

static void negative_live_exit_check(const uint8_t cookie[32])
{
    xconn xwm;
    xconn app;
    uint32_t protected_atoms[PROTECTED_COUNT];
    uint32_t wm_s0;
    uint32_t cm_s0;
    uint32_t atom_type;
    open_xwm_pair(cookie, &xwm, &app, protected_atoms, &wm_s0, &cm_s0, &atom_type);
    own_root(&xwm, &app, wm_s0, cm_s0, protected_atoms, atom_type);
    /* A legitimate empty property keeps type and format; the deletion check
     * must not treat it as removed. */
    x_change_property32_empty(&xwm, app.root, protected_atoms[2], atom_type);
    xproperty property;
    x_get_property(&app, app.root, protected_atoms[2], &property);
    if (!property.present || property.items != 0) {
        x_fail("negative check did not create the empty _NET_CLIENT_LIST");
    }
    printf("OBSERVED empty-property: present=%d type=0x%x format=%u items=%u\n",
           property.present, property.type, property.format, property.items);
    require_property_deleted(&app, app.root, protected_atoms[2]);
    x_fail("negative check passed: an empty present property was treated as deleted");
}

int main(int argc, char **argv)
{
    x_set_pump(pump);
    uint8_t cookie[32];
    fresh_cookie(cookie);
    if (argc == 2 && strcmp(argv[1], "--negative-live-exit-check") == 0) {
        negative_live_exit_check(cookie);
        return 0;
    }
    if (argc == 2 && strcmp(argv[1], "--first-cookie-id") == 0) {
        if (create_v2(PROFILES_CORE_XWM, cookie) != XSV_V2_OK) {
            x_fail("first v2 instance was not created");
        }
        printf("OBSERVED first-cookie-id: %016llx\n", cookie_id(cookie));
        if (xsv_stop(g_instance) != XSV_OK || xsv_destroy(g_instance) != XSV_OK) {
            x_fail("teardown failed");
        }
        return 0;
    }

    if (xsv_abi_version() != 1 || xsv_abi_version_v2() != 2) {
        x_fail("abi majors are %u/%u, want 1/2", xsv_abi_version(),
               xsv_abi_version_v2());
    }
    printf("PASS x01-v2-abi-version: v1=1 v2=2\n");

    xconn xwm;
    xconn app;
    uint32_t protected_atoms[PROTECTED_COUNT];
    uint32_t wm_s0;
    uint32_t cm_s0;
    uint32_t atom_type;
    open_xwm_pair(cookie, &xwm, &app, protected_atoms, &wm_s0, &cm_s0, &atom_type);
    printf("PASS x01-v2-create: enabled_profiles=0x%llx, fresh 32-byte cookie\n",
           (unsigned long long)PROFILES_CORE_XWM);
    printf("PASS x02-v2-xwm-setup: empty-auth XWM Setup accepted\n");
    printf("PASS x01-v2-app-setup: cookie-authenticated application endpoint\n");

    uint32_t focus = x_get_input_focus(&app);
    printf("PASS x01-v2-core-roundtrip: GetInputFocus focus=0x%x\n", focus);

    int big_requests = list_contains(&app, "BIG-REQUESTS");
    uint8_t big_major = 0;
    int big_present = x_query_extension(&app, "BIG-REQUESTS", &big_major);
    int big_enabled = big_present ? x_big_requests_enable(&app, big_major) : 0;
    int core_modern = big_requests && big_present && big_enabled;
    printf("OBSERVED core_modern: ListExtensions=%d QueryExtension=%d Enable=%d\n",
           big_requests, big_present, big_enabled);

    own_root(&xwm, &app, wm_s0, cm_s0, protected_atoms, atom_type);
    int selections = x_get_selection_owner(&xwm, wm_s0) == app.root &&
                     x_get_selection_owner(&xwm, cm_s0) == app.root;
    int properties = 1;
    for (int i = 0; i < PROTECTED_COUNT; i++) {
        xproperty property;
        x_get_property(&xwm, app.root, protected_atoms[i], &property);
        if (!property_active(&property)) {
            properties = 0;
        }
    }
    uint32_t masks = x_all_event_masks(&xwm, app.root);
    int redirect = (masks & X_SUBSTRUCTURE_REDIRECT) != 0;
    printf("OBSERVED xwm_icccm_ewmh: selections=%d properties=%d redirect=%d\n",
           selections, properties, redirect);
    if (!(core_modern && selections && properties && redirect)) {
        x_fail("discovered set is not {core_modern, xwm_icccm_ewmh}");
    }
    printf("PASS x02-v2-profile-discovery: {core_modern, xwm_icccm_ewmh}\n");

    close(xwm.fd);
    idle_pump(200);
    require_xwm_cleanup(&app, wm_s0, cm_s0, protected_atoms);
    printf("PASS x02-v2-orderly-stop: selections released, 7 properties deleted, redirect released\n");

    close(app.fd);
    if (xsv_stop(g_instance) != XSV_OK || xsv_destroy(g_instance) != XSV_OK) {
        x_fail("teardown failed");
    }

    /* X04 v2: a separate instance enables render_argb with the GPU profiles
     * disabled and must use a different fresh cookie. */
    uint8_t second_cookie[32];
    fresh_cookie(second_cookie);
    if (memcmp(cookie, second_cookie, sizeof(cookie)) == 0) {
        x_fail("two instances reused the same cookie");
    }
    printf("PASS x01-v2-fresh-cookie: two instances used distinct cookies\n");
    run_argb_frame_check(second_cookie);
    printf("PASS v2-host\n");
    return 0;
}
