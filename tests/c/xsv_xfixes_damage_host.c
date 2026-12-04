/*
 * Headless host for the XFIXES region + DAMAGE 1.1 UAT.
 *
 * Creates an instance that enables only `xfixes_damage`, listens on a local
 * Unix socket, adopts the independent C client, and drives the loop like a
 * compositor.  The captured CPU frame, the client's X11 read-back, and the
 * DamageNotify trace must agree.  A second core-only instance proves both
 * names are absent.  No Wayland or Present path is involved.
 */
#define _POSIX_C_SOURCE 200809L
#define _DEFAULT_SOURCE

#include "libxserver.h"

#include <errno.h>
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

#define WINDOW_SIZE 100
#define CLIP_X 10
#define CLIP_Y 10
#define HOLE_X 20
#define HOLE_Y 20
#define SCENARIO "xfixes-damage-uat"

static xsv_instance *g_instance;
static pid_t g_child = -1;
static uint8_t g_frame[WINDOW_SIZE * WINDOW_SIZE * 4];
static int g_have_frame;
static int g_surface_mapped;
static uint32_t g_surface_width;
static uint32_t g_surface_height;

static void fail_line(int line, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL %s:%d: ", SCENARIO, line);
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

static void record_event(const xsv_event *event)
{
    switch (event->header.tag) {
    case XSV_EVENT_UPSERT:
        g_surface_mapped = 1;
        g_surface_width = event->data.upsert.width;
        g_surface_height = event->data.upsert.height;
        break;
    case XSV_EVENT_FRAME: {
        const xsv_event_frame *frame = &event->data.frame;
        if (frame->width == WINDOW_SIZE && frame->height == WINDOW_SIZE &&
            frame->length >= sizeof(g_frame)) {
            memcpy(g_frame, frame->pixels, sizeof(g_frame));
            g_have_frame = 1;
        }
        xsv_status status =
            xsv_frame_done(g_instance, frame->token, XSV_PRESENTED);
        CHECK(status == XSV_OK, "frame_done returned %d", (int)status);
        break;
    }
    case XSV_EVENT_DESTROY:
    case XSV_EVENT_HIDE:
        break;
    default:
        break;
    }
}

static void pump(void)
{
    for (int index = 0; index < 8; index++) {
        xsv_status status = xsv_dispatch(g_instance, 4096);
        CHECK(status == XSV_OK, "dispatch returned %d", (int)status);
    }
    for (;;) {
        xsv_event event;
        memset(&event, 0, sizeof(event));
        event.header.size = sizeof(event);
        event.header.abi_version = xsv_abi_version();
        xsv_status status = xsv_next_event(g_instance, &event);
        if (status == XSV_AGAIN) {
            return;
        }
        CHECK(status == XSV_OK, "next_event returned %d", (int)status);
        record_event(&event);
    }
}

static int child_done(void)
{
    int status = 0;
    pid_t result = waitpid(g_child, &status, WNOHANG);
    if (result == 0) {
        return 0;
    }
    CHECK(result == g_child, "waitpid: %s", strerror(errno));
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0,
          "client exited with status %d", WEXITSTATUS(status));
    g_child = -1;
    return 1;
}

static void drive_until_exit(void)
{
    uint64_t deadline = now_ms() + 15000;
    int exited = 0;
    while (now_ms() < deadline) {
        pump();
        if (!exited) {
            exited = child_done();
        }
        if (exited) {
            /* Drain anything queued by the final requests, then stop. */
            pump();
            return;
        }
        struct pollfd poller = {.fd = xsv_poll_fd(g_instance), .events = POLLIN};
        poll(&poller, 1, 5);
    }
    fail_line(__LINE__, "timed out waiting for the client");
}

static int run_host(const char *socket_path, const xsv_config *config,
                    const char *cookie_hex, int expect_missing)
{
    unlink(socket_path);
    int listener = socket(AF_UNIX, SOCK_STREAM, 0);
    CHECK(listener >= 0, "socket: %s", strerror(errno));
    struct sockaddr_un address;
    memset(&address, 0, sizeof(address));
    address.sun_family = AF_UNIX;
    snprintf(address.sun_path, sizeof(address.sun_path), "%s", socket_path);
    CHECK(bind(listener, (struct sockaddr *)&address, sizeof(address)) == 0,
          "bind: %s", strerror(errno));
    CHECK(listen(listener, 1) == 0, "listen: %s", strerror(errno));

    xsv_config local = *config;
    xsv_status status = xsv_create(&local, &g_instance);
    CHECK(status == XSV_OK, "xsv_create returned %d", (int)status);

    g_child = fork();
    CHECK(g_child >= 0, "fork: %s", strerror(errno));
    if (g_child == 0) {
        if (expect_missing) {
            char *argv[] = {"./xfixes_damage_client", "--socket",
                            (char *)socket_path, "--cookie", (char *)cookie_hex,
                            "--expect-missing", NULL};
            execv(argv[0], argv);
        } else {
            char *argv[] = {"./xfixes_damage_client", "--socket",
                            (char *)socket_path, "--cookie", (char *)cookie_hex,
                            NULL};
            execv(argv[0], argv);
        }
        _exit(127);
    }

    int client = accept(listener, NULL, NULL);
    CHECK(client >= 0, "accept: %s", strerror(errno));
    close(listener);
    unlink(socket_path);
    status = xsv_adopt_client(g_instance, client);
    CHECK(status == XSV_OK, "adopt returned %d", (int)status);

    drive_until_exit();
    CHECK(g_child == -1, "client process did not exit");
    status = xsv_stop(g_instance);
    CHECK(status == XSV_OK, "stop returned %d", (int)status);
    xsv_destroy(g_instance);
    g_instance = NULL;
    return 0;
}

int main(int argc, char **argv)
{
    CHECK(argc == 2, "usage: %s <xfixes_damage_client>", argv[0]);
    (void)argv;
    const char *cookie = "xfixes-damage";
    char cookie_hex[64];
    for (size_t index = 0; index < strlen(cookie); index++) {
        sprintf(cookie_hex + index * 2, "%02x", (unsigned char)cookie[index]);
    }
    cookie_hex[strlen(cookie) * 2] = '\0';

    xsv_config config;
    memset(&config, 0, sizeof(config));
    config.size = XSV_CONFIG_V2_BYTES;
    config.abi_version = XSV_CONFIG_VERSION_EXTENSIONS;
    config.root_width = 640;
    config.root_height = 480;
    config.max_clients = 2;
    config.max_request_units = 4096;
    config.max_pixmap_bytes = 32 * 1024 * 1024;
    config.max_surfaces = 8;
    config.frame_credit = 2;
    config.max_leases = 32;
    config.max_queued_input = 8;
    config.max_output_bytes = 512 * 1024;
    config.cookie = (const uint8_t *)cookie;
    config.cookie_len = strlen(cookie);
    config.enabled_extensions = XSV_EXTENSION_XFIXES_DAMAGE;

    run_host("xfixes-damage.sock", &config, cookie_hex, 0);

    CHECK(g_surface_mapped, "the window surface was never mapped");
    CHECK(g_surface_width == WINDOW_SIZE && g_surface_height == WINDOW_SIZE,
          "surface geometry %ux%u", g_surface_width, g_surface_height);
    CHECK(g_have_frame, "no CPU frame was captured");
    #define FRAME_PIXEL(x, y)                                                       \
        (&g_frame[((size_t)(y) * WINDOW_SIZE + (x)) * 4])
    const uint8_t *inside = FRAME_PIXEL(CLIP_X + 1, CLIP_Y + 1);
    const uint8_t *hole = FRAME_PIXEL(HOLE_X + 1, HOLE_Y + 1);
    const uint8_t *outside = FRAME_PIXEL(0, 0);
    CHECK(inside[0] == 0xFF && inside[1] == 0xFF && inside[2] == 0xFF,
          "host frame did not paint the clip interior");
    CHECK(hole[0] == 0 && hole[1] == 0 && hole[2] == 0,
          "host frame painted the clip hole");
    CHECK(outside[0] == 0 && outside[1] == 0 && outside[2] == 0,
          "host frame painted outside the clip");

    /* Restart core-only: both names must be absent. */
    xsv_config core = config;
    core.enabled_extensions = 0;
    g_have_frame = 0;
    g_surface_mapped = 0;
    run_host("xfixes-core.sock", &core, cookie_hex, 1);

    printf("PASS " SCENARIO "\n");
    return 0;
}
