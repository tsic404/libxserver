/*
 * TC-78 headless SHAPE demo host.
 *
 * Creates an instance that enables only SHAPE, listens on a local Unix
 * socket, adopts `x11-app --shape-demo`, and drives the loop exactly like a
 * compositor: poll the borrowed descriptor, dispatch, drain host events.
 * The operator action that applies the mask is delivered on the client's
 * stdin; frames before and after and the pointer trace are asserted here.
 */
#define _POSIX_C_SOURCE 200809L
#define _DEFAULT_SOURCE

#include "libxserver.h"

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

#define MAX_SURFACES 8
#define MAX_LEASES 32
#define DEMO_SIZE 200
#define INSET 20

static xsv_instance *g_instance;
static pid_t g_child = -1;
static int g_control = -1;
static const char *g_log_path = "x11-app.log";
static const char *g_scenario = "shape-demo";

static void fail_line(int line, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL %s:%d: ", g_scenario, line);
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

typedef struct {
    uint64_t surface;
    int present;
    xsv_rect rect;
    uint32_t stacking;
} surface_record;

typedef struct {
    uint64_t token;
    uint64_t surface;
    const uint8_t *pixels;
    uint32_t width;
    uint32_t height;
} frame_record;

static surface_record g_surfaces[MAX_SURFACES];
static int g_surface_count;
static frame_record g_frames[MAX_SURFACES];
static int g_frame_count;
static uint64_t g_tokens[MAX_LEASES];
static int g_token_count;
static int g_destroyed[MAX_SURFACES];
static uint64_t g_front_surface;

static uint64_t now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}

static surface_record *surface_of(uint64_t surface, int create)
{
    for (int i = 0; i < g_surface_count; i++) {
        if (g_surfaces[i].surface == surface) {
            return &g_surfaces[i];
        }
    }
    if (!create || g_surface_count >= MAX_SURFACES) {
        return NULL;
    }
    surface_record *record = &g_surfaces[g_surface_count++];
    memset(record, 0, sizeof(*record));
    record->surface = surface;
    return record;
}

static frame_record *frame_of(uint64_t surface)
{
    for (int i = 0; i < g_frame_count; i++) {
        if (g_frames[i].surface == surface) {
            return &g_frames[i];
        }
    }
    return NULL;
}

static void record_event(const xsv_event *event)
{
    switch (event->header.tag) {
    case XSV_EVENT_UPSERT: {
        surface_record *record = surface_of(event->header.surface, 1);
        if (record == NULL) {
            return;
        }
        record->present = 1;
        record->rect = (xsv_rect){event->data.upsert.x, event->data.upsert.y,
                                  event->data.upsert.width,
                                  event->data.upsert.height};
        record->stacking = event->data.upsert.stacking;
        break;
    }
    case XSV_EVENT_FRAME: {
        frame_record *record = frame_of(event->header.surface);
        if (record == NULL) {
            CHECK(g_frame_count < MAX_SURFACES, "frame overflow");
            record = &g_frames[g_frame_count++];
            record->surface = event->header.surface;
        }
        record->token = event->data.frame.token;
        record->pixels = event->data.frame.pixels;
        record->width = event->data.frame.width;
        record->height = event->data.frame.height;
        CHECK(event->data.frame.length == record->width * record->height * 4,
              "frame length %u for %ux%u", event->data.frame.length,
              record->width, record->height);
        int known = 0;
        for (int i = 0; i < g_token_count; i++) {
            if (g_tokens[i] == record->token) {
                known = 1;
            }
        }
        if (known) {
            return;
        }
        CHECK(g_token_count < MAX_LEASES, "lease overflow");
        g_tokens[g_token_count++] = record->token;
        break;
    }
    case XSV_EVENT_DESTROY: {
        for (int i = 0; i < g_surface_count; i++) {
            if (g_surfaces[i].surface == event->header.surface) {
                g_destroyed[i] = 1;
            }
        }
        break;
    }
    case XSV_EVENT_HIDE:
        break;
    default:
        break;
    }
}

static void pump(void)
{
    for (int i = 0; i < 8; i++) {
        xsv_status status = xsv_dispatch(g_instance, 4096);
        CHECK(status == XSV_OK, "dispatch returned %d", (int)status);
    }
    while (1) {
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

static int surfaces_ready(void)
{
    if (g_surface_count < 2 || g_frame_count < 2) {
        return 0;
    }
    for (int i = 0; i < g_surface_count; i++) {
        if (!g_surfaces[i].present || frame_of(g_surfaces[i].surface) == NULL) {
            return 0;
        }
    }
    return 1;
}

static void wait_until(int (*predicate)(void), const char *what)
{
    uint64_t deadline = now_ms() + 5000;
    while (!predicate()) {
        CHECK(now_ms() < deadline, "timed out waiting for %s", what);
        pump();
        usleep(2000);
    }
}

static int pixel_is_black(const frame_record *record, uint32_t x, uint32_t y)
{
    const uint8_t *bytes = record->pixels + ((size_t)y * record->width + x) * 4;
    return bytes[0] == 0 && bytes[1] == 0 && bytes[2] == 0;
}

static int read_log(char *buffer, size_t capacity)
{
    FILE *file = fopen(g_log_path, "r");
    if (file == NULL) {
        buffer[0] = '\0';
        return 0;
    }
    size_t got = fread(buffer, 1, capacity - 1, file);
    fclose(file);
    buffer[got] = '\0';
    return (int)got;
}

static int log_contains(const char *needle)
{
    static char buffer[65536];
    read_log(buffer, sizeof(buffer));
    return strstr(buffer, needle) != NULL;
}

static int log_motion_count(void)
{
    static char buffer[65536];
    read_log(buffer, sizeof(buffer));
    int count = 0;
    const char *cursor = buffer;
    while ((cursor = strstr(cursor, "\"event\":\"motion\"")) != NULL) {
        count++;
        cursor++;
    }
    return count;
}

static unsigned log_last_motion_window(void)
{
    static char buffer[65536];
    read_log(buffer, sizeof(buffer));
    const char *cursor = buffer;
    const char *last = NULL;
    while ((cursor = strstr(cursor, "\"event\":\"motion\"")) != NULL) {
        last = cursor;
        cursor++;
    }
    if (last == NULL) {
        return 0;
    }
    const char *window = strstr(last, "\"event_window\":");
    if (window == NULL) {
        return 0;
    }
    return (unsigned)strtoul(window + strlen("\"event_window\":"), NULL, 10);
}

static int setup_logged(void)
{
    return log_contains("\"event\":\"shape_setup\"");
}

static int mask_frame_ready(void)
{
    frame_record *frame = frame_of(g_front_surface);
    if (frame == NULL) {
        return 0;
    }
    return pixel_is_black(frame, INSET / 2, INSET / 2);
}

static int destroyed_count(void)
{
    int count = 0;
    for (int i = 0; i < g_surface_count; i++) {
        count += g_destroyed[i];
    }
    return count;
}

static int both_surfaces_destroyed(void)
{
    return destroyed_count() >= 2;
}

static unsigned log_window_id(const char *field)
{
    static char buffer[65536];
    read_log(buffer, sizeof(buffer));
    const char *setup = strstr(buffer, "\"event\":\"shape_setup\"");
    if (setup == NULL) {
        return 0;
    }
    const char *key = strstr(setup, field);
    if (key == NULL) {
        return 0;
    }
    return (unsigned)strtoul(key + strlen(field), NULL, 10);
}

int main(int argc, char **argv)
{
    CHECK(argc == 2, "usage: %s <x11-app>", argv[0]);
    const char *app = argv[1];
    const char *socket_path = "x11-shape.sock";
    unlink(socket_path);
    unlink(g_log_path);

    int listener = socket(AF_UNIX, SOCK_STREAM, 0);
    CHECK(listener >= 0, "socket: %s", strerror(errno));
    struct sockaddr_un address;
    memset(&address, 0, sizeof(address));
    address.sun_family = AF_UNIX;
    snprintf(address.sun_path, sizeof(address.sun_path), "%s", socket_path);
    CHECK(bind(listener, (struct sockaddr *)&address, sizeof(address)) == 0,
          "bind: %s", strerror(errno));
    CHECK(listen(listener, 1) == 0, "listen: %s", strerror(errno));

    int control[2];
    CHECK(pipe(control) == 0, "pipe: %s", strerror(errno));
    g_child = fork();
    CHECK(g_child >= 0, "fork: %s", strerror(errno));
    if (g_child == 0) {
        dup2(control[0], STDIN_FILENO);
        close(control[0]);
        close(control[1]);
        char cookie_hex[3 * sizeof("shape-demo")];
        const char *cookie = "shape-demo";
        for (size_t i = 0; i < strlen(cookie); i++) {
            sprintf(cookie_hex + i * 2, "%02x", (unsigned char)cookie[i]);
        }
        cookie_hex[strlen(cookie) * 2] = '\0';
        execl(app, app, "--socket", socket_path, "--cookie", cookie_hex,
              "--log", g_log_path, "--shape-demo", "--shape-size", "200,200",
              "--shape-inset", "20", (char *)NULL);
        _exit(127);
    }
    close(control[0]);
    g_control = control[1];

    int client = accept(listener, NULL, NULL);
    CHECK(client >= 0, "accept: %s", strerror(errno));
    close(listener);
    unlink(socket_path);

    static const uint8_t cookie[] = "shape-demo";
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
    config.max_output_bytes = 256 * 1024;
    config.cookie = cookie;
    config.cookie_len = sizeof(cookie) - 1;
    config.enabled_extensions = XSV_EXTENSION_SHAPE;
    xsv_status status = xsv_create(&config, &g_instance);
    CHECK(status == XSV_OK, "xsv_create returned %d", (int)status);
    status = xsv_adopt_client(g_instance, client);
    CHECK(status == XSV_OK, "adopt returned %d", (int)status);

    wait_until(surfaces_ready, "two mapped surfaces and frames");
    wait_until(setup_logged, "the demo setup log");
    unsigned front_id = log_window_id("\"front\":");
    unsigned back_id = log_window_id("\"back\":");
    CHECK(front_id != 0 && back_id != 0 && front_id != back_id,
          "demo window ids: front=%u back=%u", front_id, back_id);

    surface_record *front = NULL;
    for (int i = 0; i < g_surface_count; i++) {
        if (front == NULL || g_surfaces[i].stacking > front->stacking) {
            front = &g_surfaces[i];
        }
    }
    CHECK(front != NULL && front->rect.width == DEMO_SIZE &&
              front->rect.height == DEMO_SIZE,
          "front surface geometry is wrong");
    g_front_surface = front->surface;
    frame_record *before = frame_of(g_front_surface);
    CHECK(before != NULL, "no frame for the front surface");
    CHECK(!pixel_is_black(before, INSET / 2, INSET / 2),
          "front corner should be filled before the mask");
    CHECK(!pixel_is_black(before, DEMO_SIZE / 2, DEMO_SIZE / 2),
          "front center should be filled before the mask");
    uint32_t before_width = before->width;
    uint32_t before_height = before->height;
    const uint8_t *before_pixels = before->pixels;
    uint8_t center_before[3];
    {
        const uint8_t *bytes =
            before_pixels + ((size_t)(DEMO_SIZE / 2) * before_width +
                             DEMO_SIZE / 2) * 4;
        center_before[0] = bytes[0];
        center_before[1] = bytes[1];
        center_before[2] = bytes[2];
    }
    xsv_rect before_rect = front->rect;

    xsv_input activate;
    memset(&activate, 0, sizeof(activate));
    activate.size = sizeof(activate);
    activate.abi_version = xsv_abi_version();
    activate.kind = XSV_INPUT_ACTIVATE;
    activate.x = 0;
    activate.y = 0;
    activate.time = 1;
    status = xsv_inject_input(g_instance, &activate);
    CHECK(status == XSV_OK, "seat activation returned %d", (int)status);
    pump();

    CHECK(write(g_control, "apply\n", 6) == 6, "write apply: %s", strerror(errno));
    wait_until(mask_frame_ready, "the post-mask frame");
    frame_record *after = frame_of(g_front_surface);
    CHECK(after->width == before_width && after->height == before_height,
          "frame size changed with the mask");
    CHECK(after->pixels != before_pixels,
          "the post-mask frame reused the pre-mask lease");
    {
        const uint8_t *bytes =
            before_pixels + ((size_t)(DEMO_SIZE / 2) * before_width +
                             DEMO_SIZE / 2) * 4;
        CHECK(bytes[0] == center_before[0] && bytes[1] == center_before[1] &&
                  bytes[2] == center_before[2],
              "the pre-mask lease bytes changed");
    }
    CHECK(pixel_is_black(after, INSET / 2, INSET / 2),
          "the mask did not cut out the front corner");
    {
        const uint8_t *bytes =
            after->pixels + ((size_t)(DEMO_SIZE / 2) * after->width +
                             DEMO_SIZE / 2) * 4;
        CHECK(bytes[0] == center_before[0] && bytes[1] == center_before[1] &&
                  bytes[2] == center_before[2],
              "the front center color changed with the mask");
    }
    int upserts = 0;
    for (int i = 0; i < g_surface_count; i++) {
        if (g_surfaces[i].surface == g_front_surface) {
            upserts = g_surfaces[i].rect.width == before_rect.width &&
                      g_surfaces[i].rect.height == before_rect.height;
        }
    }
    CHECK(upserts, "front geometry changed with the mask");
    CHECK(!log_contains("\"event\":\"error\""), "the demo logged an X error");

    xsv_input motion;
    memset(&motion, 0, sizeof(motion));
    motion.size = sizeof(motion);
    motion.abi_version = xsv_abi_version();
    motion.kind = XSV_INPUT_MOTION;
    motion.time = 10;
    motion.x = DEMO_SIZE / 2;
    motion.y = DEMO_SIZE / 2;
    int before_motions = log_motion_count();
    status = xsv_inject_input(g_instance, &motion);
    CHECK(status == XSV_OK, "center motion returned %d", (int)status);
    for (int i = 0; i < 200 && log_motion_count() == before_motions; i++) {
        pump();
        usleep(2000);
    }
    CHECK(log_motion_count() == before_motions + 1,
          "center move delivered %d motions", log_motion_count() - before_motions);
    CHECK(log_last_motion_window() == front_id,
          "center move went to %u, want front %u", log_last_motion_window(),
          front_id);

    motion.x = INSET / 2;
    motion.y = INSET / 2;
    motion.time = 20;
    before_motions = log_motion_count();
    status = xsv_inject_input(g_instance, &motion);
    CHECK(status == XSV_OK, "corner motion returned %d", (int)status);
    for (int i = 0; i < 200 && log_motion_count() == before_motions; i++) {
        pump();
        usleep(2000);
    }
    CHECK(log_motion_count() == before_motions + 1,
          "corner move delivered %d motions", log_motion_count() - before_motions);
    CHECK(log_last_motion_window() == back_id,
          "corner move went to %u, want back %u", log_last_motion_window(),
          back_id);

    close(g_control);
    g_control = -1;
    for (int i = 0; i < 200 && !both_surfaces_destroyed(); i++) {
        pump();
        usleep(2000);
    }
    CHECK(both_surfaces_destroyed(), "surfaces did not retire after the client closed");
    for (int i = 0; i < g_token_count; i++) {
        xsv_status returned = xsv_frame_done(g_instance, g_tokens[i], XSV_PRESENTED);
        CHECK(returned == XSV_OK || returned == XSV_STALE,
              "frame_done(%llu) returned %d", (unsigned long long)g_tokens[i],
              (int)returned);
    }
    pump();
    CHECK(!log_contains("\"event\":\"error\""), "the demo logged an X error");
    int stderr_status = xsv_stop(g_instance);
    CHECK(stderr_status == XSV_OK, "xsv_stop returned %d", (int)stderr_status);
    CHECK(xsv_destroy(g_instance) == XSV_OK, "xsv_destroy failed");
    g_instance = NULL;

    kill(g_child, SIGTERM);
    waitpid(g_child, NULL, 0);
    printf("PASS %s surfaces=%d frames=%d destroys=%d center=%02x%02x%02x "
           "motion=front:%u,back:%u\n",
           g_scenario, g_surface_count, g_frame_count, destroyed_count(),
           center_before[2], center_before[1], center_before[0], front_id,
           back_id);
    return 0;
}
