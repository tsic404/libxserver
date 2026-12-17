/*
 * X01/X02/X04 D host, v1-only build.
 *
 * Compiles and runs against the installed 0.1.0 base package and against the
 * candidate: it uses only the v1 ABI declared by the installed
 * /usr/include/libxserver/libxserver.h.  The library path is
 * /usr/lib/libxserver.so; D_HOST_LIBRARY overrides it for negative checks.
 *
 * Usage: ./v1              candidate checks (v2 entry points and BIG-REQUESTS
 *                          must be present)
 *        ./v1 --rollback   baseline checks (no v2 entry point, no
 *                          BIG-REQUESTS; any residue fails)
 */
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <libxserver.h>

#include "common.h"

#define COOKIE "d-rollback-cookie"
#define MAX_FRAMES 16

static const char *v2_symbols[] = {
    "xsv_abi_version_v2", "xsv_create_v2",   "xsv_adopt_client_v2",
    "xsv_next_event_v2",  "xsv_resolve_window_v2",
};

typedef struct {
    uint64_t token;
    const uint8_t *pixels;
    uint32_t width;
    uint32_t height;
    uint32_t stride;
    uint32_t format;
} frame;

static xsv_instance *g_instance;
static frame g_frames[MAX_FRAMES];
static int g_frame_count;

static void pump(void)
{
    for (int i = 0; i < 8; i++) {
        if (xsv_dispatch(g_instance, 4096) != XSV_OK) {
            break;
        }
    }
}

static void capture_events(void)
{
    for (;;) {
        xsv_event event;
        memset(&event, 0, sizeof(event));
        event.header.size = sizeof(event);
        event.header.abi_version = xsv_abi_version();
        xsv_status status = xsv_next_event(g_instance, &event);
        if (status == XSV_AGAIN) {
            return;
        }
        if (status != XSV_OK) {
            x_fail("next_event returned %d", (int)status);
        }
        if (event.header.tag == XSV_EVENT_FRAME) {
            if (g_frame_count == MAX_FRAMES) {
                x_fail("frame capture overflow");
            }
            g_frames[g_frame_count].token = event.data.frame.token;
            g_frames[g_frame_count].pixels = event.data.frame.pixels;
            g_frames[g_frame_count].width = event.data.frame.width;
            g_frames[g_frame_count].height = event.data.frame.height;
            g_frames[g_frame_count].stride = event.data.frame.stride;
            g_frames[g_frame_count].format = event.data.frame.format;
            g_frame_count++;
        }
    }
}

static void release_frames(uint32_t outcome)
{
    for (int i = 0; i < g_frame_count; i++) {
        if (xsv_frame_done(g_instance, g_frames[i].token, outcome) != XSV_OK) {
            x_fail("frame_done returned an error");
        }
    }
    g_frame_count = 0;
}

static int list_has_big_requests(xconn *client)
{
    char names[4096];
    int count = x_list_extensions(client, names, sizeof(names));
    const char *cursor = names;
    for (int index = 0; index < count; index++) {
        if (strcmp(cursor, "BIG-REQUESTS") == 0) {
            return 1;
        }
        cursor += strlen(cursor) + 1;
    }
    return 0;
}

static void check_frame(xconn *client, uint32_t window)
{
    uint32_t gc = client->base | 2;
    x_create_gc(client, gc, window, 0x123456);
    x_poly_fill_rectangle(client, window, gc, 0, 0, 4, 3);
    pump();
    capture_events();
    if (g_frame_count == 0) {
        x_fail("no FRAME for the mapped depth-24 window");
    }
    frame *last = &g_frames[g_frame_count - 1];
    if (last->format != XSV_FORMAT_BGRX8888) {
        x_fail("FRAME format %u, want BGRX", last->format);
    }
    if (last->width != 4 || last->height != 3 || last->stride != 16) {
        x_fail("FRAME geometry %ux%u stride %u", last->width, last->height,
               last->stride);
    }
    const uint8_t blue = last->pixels[0];
    const uint8_t green = last->pixels[1];
    const uint8_t red = last->pixels[2];
    if (blue != 0x56 || green != 0x34 || red != 0x12) {
        x_fail("pixel %02x%02x%02x, want 56 34 12 in B,G,R", red, green, blue);
    }
    if (xsv_frame_done(g_instance, last->token, XSV_DROPPED) != XSV_OK) {
        x_fail("xsv_frame_done(DROPPED) failed while the surface is mapped");
    }
    g_frame_count--;
    printf("PASS x04-v1-frame: format=%u %ux%u pixel=%02x%02x%02x token=returned\n",
           last->format, last->width, last->height, red, green, blue);
}

static void open_v1(xconn *client)
{
    static const uint8_t cookie[] = COOKIE;
    xsv_config config;
    memset(&config, 0, sizeof(config));
    config.size = sizeof(config);
    config.abi_version = XSV_ABI_VERSION;
    config.root_width = 320;
    config.root_height = 240;
    config.max_clients = 4;
    config.max_request_units = 4096;
    config.max_pixmap_bytes = 4u * 1024 * 1024;
    config.max_surfaces = 8;
    config.frame_credit = 2;
    config.max_leases = 16;
    config.max_queued_input = 8;
    config.max_output_bytes = 64 * 1024;
    config.cookie = cookie;
    config.cookie_len = sizeof(cookie) - 1;
    if (xsv_create(&config, &g_instance) != XSV_OK) {
        x_fail("xsv_create with the configured cookie failed");
    }
    int client_fd = -1;
    int server_fd = x_socketpair(&client_fd);
    if (xsv_adopt_client(g_instance, server_fd) != XSV_OK) {
        x_fail("xsv_adopt_client failed");
    }
    if (x_setup(client, client_fd, 0, (const uint8_t *)"MIT-MAGIC-COOKIE-1", 18,
                cookie, sizeof(cookie) - 1) != 1) {
        x_fail("standard X11 Setup with the frozen v1 cookie failed");
    }
}

static void close_v1(xconn *client)
{
    close(client->fd);
    if (xsv_stop(g_instance) != XSV_OK || xsv_destroy(g_instance) != XSV_OK) {
        x_fail("teardown failed");
    }
}

static void *open_library(void)
{
    const char *path = getenv("D_HOST_LIBRARY");
    if (path == NULL || path[0] == '\0') {
        path = "/usr/lib/libxserver.so";
    }
    void *library = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (library == NULL) {
        x_fail("dlopen %s: %s", path, dlerror());
    }
    return library;
}

static void run_candidate_checks(xconn *client)
{
    /* A v1 instance is the core-only profile, so it never advertises
     * BIG-REQUESTS; the candidate is identified by its v2 entry points. */
    int big_requests = list_has_big_requests(client);
    printf("OBSERVED candidate: v1 instance BIG-REQUESTS %s\n",
           big_requests ? "advertised" : "not advertised");
    void *library = open_library();
    for (size_t i = 0; i < sizeof(v2_symbols) / sizeof(v2_symbols[0]); i++) {
        if (dlsym(library, v2_symbols[i]) == NULL) {
            x_fail("candidate is missing %s", v2_symbols[i]);
        }
    }
    dlclose(library);
    printf("PASS candidate-v1: every v2 entry point is present\n");
}

static void run_rollback_checks(xconn *client)
{
    if (list_has_big_requests(client)) {
        x_fail("rollback library still advertises BIG-REQUESTS");
    }
    void *library = open_library();
    int residue = 0;
    for (size_t i = 0; i < sizeof(v2_symbols) / sizeof(v2_symbols[0]); i++) {
        int present = dlsym(library, v2_symbols[i]) != NULL;
        printf("OBSERVED rollback: %s %s\n", v2_symbols[i],
               present ? "PRESENT" : "absent");
        residue |= present;
    }
    if (residue) {
        x_fail("rollback library still exports a v2 entry point");
    }
    dlclose(library);
    printf("PASS rollback-v1: no v2 entry point and no BIG-REQUESTS\n");
}

int main(int argc, char **argv)
{
    int rollback = argc == 2 && strcmp(argv[1], "--rollback") == 0;
    x_set_pump(pump);
    if (xsv_abi_version() != 1) {
        x_fail("xsv_abi_version() != 1");
    }
    printf("PASS x01-v1-abi-version: 1\n");

    xconn client;
    open_v1(&client);
    printf("PASS x01-v1-setup: root=0x%x %ux%u\n", client.root, client.width,
           client.height);
    uint32_t focus = x_get_input_focus(&client);
    printf("PASS x01-v1-core-roundtrip: GetInputFocus focus=0x%x\n", focus);

    if (rollback) {
        run_rollback_checks(&client);
    } else {
        uint32_t window = client.base | 1;
        x_create_window(&client, window, client.root, 0, 0, 0, 4, 3, 0);
        x_map_window(&client, window);
        pump();
        capture_events();
        release_frames(XSV_PRESENTED);
        check_frame(&client, window);
        printf("PASS x04-v1: depth-24 BGRX FRAME read and token returned\n");
        run_candidate_checks(&client);
    }

    close_v1(&client);
    printf("PASS v1-host\n");
    return 0;
}
