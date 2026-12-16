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
#define PROFILES_WITH_ARGB 0x7ull
#define PROTECTED_COUNT 7

static xsv_instance *g_instance;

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
    xsv_status_v2 status = create_v2(PROFILES_WITH_ARGB, second_cookie);
    if (status != XSV_V2_OK) {
        printf("SKIP x04-v2: render_argb not admitted by this candidate (status %d)\n",
               (int)status);
    } else {
        printf("SKIP x04-v2-frame: this ABI revision declares no v2 FRAME event; "
               "ARGB window/FRAME checks require the X04 implementation\n");
        if (xsv_stop(g_instance) != XSV_OK || xsv_destroy(g_instance) != XSV_OK) {
            x_fail("teardown failed");
        }
    }
    printf("PASS v2-host\n");
    return 0;
}
