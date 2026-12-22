/*
 * TC-119 headless RENDER demo host.
 *
 * Creates an instance that enables only RENDER, listens on a local Unix
 * socket, adopts `x11-app --render-demo`, and drives the loop like a
 * compositor: poll the borrowed descriptor, dispatch, drain host events.  The
 * operator action is delivered on the client's stdin; the blue and drawn
 * frames are compared against the demo's X11 read-back, then the same demo is
 * restarted against the default profile and must report RENDER unavailable.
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

#define MAX_LEASES 32
#define WINDOW_WIDTH 16
#define WINDOW_HEIGHT 12

static xsv_instance *g_instance;
static pid_t g_child = -1;
static int g_control = -1;
static const char *g_log_path = "render-demo.log";

static void fail_line(int line, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL render-demo:%d: ", line);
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

typedef struct {
    uint64_t token;
    uint64_t surface;
    uint32_t width;
    uint32_t height;
    uint8_t *pixels;
    int present;
    int destroyed;
    xsv_rect rect;
} surface_record;

static surface_record g_surfaces[8];
static int g_surface_count;
static uint64_t g_tokens[MAX_LEASES];
static int g_token_count;

static surface_record *surface_of(uint64_t id, int create)
{
    for (int i = 0; i < g_surface_count; i++) {
        if (g_surfaces[i].surface == id) {
            return &g_surfaces[i];
        }
    }
    if (!create || g_surface_count >= 8) {
        return NULL;
    }
    surface_record *record = &g_surfaces[g_surface_count++];
    memset(record, 0, sizeof(*record));
    record->surface = id;
    return record;
}

static void record_event(const xsv_event *event)
{
    switch (event->header.tag) {
    case XSV_EVENT_UPSERT: {
        surface_record *record = surface_of(event->header.surface, 1);
        if (record == NULL) {
            return;
        }
        record->rect = (xsv_rect){event->data.upsert.x, event->data.upsert.y,
                                  event->data.upsert.width,
                                  event->data.upsert.height};
        break;
    }
    case XSV_EVENT_FRAME: {
        surface_record *record = surface_of(event->header.surface, 1);
        CHECK(record != NULL, "frame for an unknown surface");
        CHECK(event->data.frame.length ==
                  event->data.frame.width * event->data.frame.height * 4,
              "frame length %u for %ux%u", event->data.frame.length,
              event->data.frame.width, event->data.frame.height);
        free(record->pixels);
        record->pixels = malloc(event->data.frame.length);
        CHECK(record->pixels != NULL, "frame copy allocation");
        memcpy(record->pixels, event->data.frame.pixels,
               event->data.frame.length);
        record->width = event->data.frame.width;
        record->height = event->data.frame.height;
        record->token = event->data.frame.token;
        record->present = 1;
        int known = 0;
        for (int i = 0; i < g_token_count; i++) {
            if (g_tokens[i] == record->token) {
                known = 1;
            }
        }
        if (!known) {
            CHECK(g_token_count < MAX_LEASES, "lease overflow");
            g_tokens[g_token_count++] = record->token;
        }
        break;
    }
    case XSV_EVENT_DESTROY: {
        surface_record *record = surface_of(event->header.surface, 0);
        if (record != NULL) {
            record->destroyed = 1;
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

static surface_record *demo_surface(void)
{
    for (int i = 0; i < g_surface_count; i++) {
        if (g_surfaces[i].rect.width == WINDOW_WIDTH &&
            g_surfaces[i].rect.height == WINDOW_HEIGHT) {
            return &g_surfaces[i];
        }
    }
    return NULL;
}

static int buffer_pixel_is(const uint8_t *pixels, uint32_t width, uint32_t x,
                           uint32_t y, uint8_t red, uint8_t green,
                           uint8_t blue)
{
    if (pixels == NULL) {
        return 0;
    }
    const uint8_t *bytes = pixels + ((size_t)y * width + x) * 4;
    return bytes[0] == blue && bytes[1] == green && bytes[2] == red;
}

static int pixel_is(const surface_record *record, uint32_t x, uint32_t y,
                    uint8_t red, uint8_t green, uint8_t blue)
{
    if (x >= record->width || y >= record->height) {
        return 0;
    }
    return buffer_pixel_is(record->pixels, record->width, x, y, red, green,
                           blue);
}

static int blue_frame_ready(void)
{
    surface_record *record = demo_surface();
    return record != NULL && record->present && !record->destroyed &&
           pixel_is(record, 0, 4, 0, 0, 255) &&
           pixel_is(record, 2, 4, 0, 0, 255) &&
           pixel_is(record, 4, 4, 0, 0, 255) &&
           pixel_is(record, 0, 0, 0, 0, 255);
}

static int drawn_frame_ready(void)
{
    surface_record *record = demo_surface();
    return record != NULL && record->present && !record->destroyed &&
           pixel_is(record, 0, 4, 0, 0, 255) &&
           pixel_is(record, 2, 4, 120, 0, 135) &&
           pixel_is(record, 4, 4, 255, 0, 0);
}

static int read_leases(void)
{
    for (int i = 0; i < g_token_count; i++) {
        xsv_status status = xsv_frame_done(g_instance, g_tokens[i], XSV_PRESENTED);
        if (status != XSV_OK) {
            return 0;
        }
    }
    g_token_count = 0;
    return 1;
}

static int read_log(const char *path, char *buffer, size_t capacity)
{
    FILE *file = fopen(path, "r");
    if (file == NULL) {
        buffer[0] = '\0';
        return 0;
    }
    size_t got = fread(buffer, 1, capacity - 1, file);
    fclose(file);
    buffer[got] = '\0';
    return (int)got;
}

static int log_contains(const char *path, const char *needle)
{
    static char buffer[131072];
    read_log(path, buffer, sizeof(buffer));
    return strstr(buffer, needle) != NULL;
}

static int log_count(const char *path, const char *needle)
{
    static char buffer[131072];
    read_log(path, buffer, sizeof(buffer));
    int count = 0;
    const char *cursor = buffer;
    while ((cursor = strstr(cursor, needle)) != NULL) {
        count++;
        cursor++;
    }
    return count;
}

/* The demo logs `"p0":<pixel>,"p2":...,"p4":...`; read one field from the
 * last matching log line as an unsigned value. */
static unsigned log_phase_value(const char *phase, const char *field)
{
    static char buffer[131072];
    read_log(g_log_path, buffer, sizeof(buffer));
    char needle[64];
    snprintf(needle, sizeof(needle), "\"phase\":\"%s\"", phase);
    const char *line = strstr(buffer, needle);
    if (line == NULL) {
        return 0xffffffffu;
    }
    const char *value = strstr(line, field);
    if (value == NULL) {
        return 0xffffffffu;
    }
    return (unsigned)strtoul(value + strlen(field), NULL, 10);
}

static int before_readback_logged(void)
{
    return log_contains(g_log_path, "\"phase\":\"before\"");
}

static int after_readback_logged(void)
{
    return log_contains(g_log_path, "\"phase\":\"after\"");
}

static int demo_surface_destroyed(void)
{
    for (int i = 0; i < g_surface_count; i++) {
        if (g_surfaces[i].rect.width == WINDOW_WIDTH &&
            g_surfaces[i].rect.height == WINDOW_HEIGHT &&
            g_surfaces[i].destroyed) {
            return 1;
        }
    }
    return 0;
}

static int default_profile_ready(void)
{
    return log_contains(g_log_path, "\"event\":\"render_unavailable\"");
}

static void wait_until(int (*predicate)(void), const char *what)
{
    uint64_t deadline = now_ms() + 8000;
    while (!predicate()) {
        CHECK(now_ms() < deadline, "timed out waiting for %s", what);
        pump();
        usleep(2000);
    }
}

static void run_demo(const char *app, int enabled_extensions, const char *log_path,
                     int (*ready)(void), const char *what)
{
    const char *socket_path = "x11-render.sock";
    unlink(socket_path);
    unlink(log_path);
    g_surface_count = 0;
    g_token_count = 0;
    g_log_path = log_path;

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
        char cookie_hex[32];
        const char *cookie = "render-demo";
        for (size_t i = 0; i < strlen(cookie); i++) {
            sprintf(cookie_hex + i * 2, "%02x", (unsigned char)cookie[i]);
        }
        cookie_hex[strlen(cookie) * 2] = '\0';
        execl(app, app, "--socket", socket_path, "--cookie", cookie_hex,
              "--log", log_path, "--render-demo", (char *)NULL);
        _exit(127);
    }
    close(control[0]);
    g_control = control[1];

    struct pollfd accept_fd = {.fd = listener, .events = POLLIN};
    CHECK(poll(&accept_fd, 1, 8000) == 1,
          "timed out waiting for the demo connection");
    int client = accept(listener, NULL, NULL);
    CHECK(client >= 0, "accept: %s", strerror(errno));
    close(listener);
    unlink(socket_path);

    static const uint8_t cookie[] = "render-demo";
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
    config.frame_credit = 8;
    config.max_leases = 32;
    config.max_queued_input = 8;
    config.max_output_bytes = 256 * 1024;
    config.cookie = cookie;
    config.cookie_len = sizeof(cookie) - 1;
    config.enabled_extensions = (uint32_t)enabled_extensions;
    xsv_status status = xsv_create(&config, &g_instance);
    CHECK(status == XSV_OK, "xsv_create returned %d", (int)status);
    status = xsv_adopt_client(g_instance, client);
    CHECK(status == XSV_OK, "adopt returned %d", (int)status);

    wait_until(ready, what);
    CHECK(read_leases(), "lease return failed");
}

static void close_control(void)
{
    if (g_control >= 0) {
        close(g_control);
        g_control = -1;
    }
}

static void finish_demo(void)
{
    close_control();
    if (g_child > 0) {
        int status = 0;
        waitpid(g_child, &status, 0);
        g_child = -1;
        CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0,
              "demo exited with status %d", status);
    }
    if (g_instance != NULL) {
        CHECK(xsv_stop(g_instance) == XSV_OK, "xsv_stop failed");
        CHECK(xsv_destroy(g_instance) == XSV_OK, "xsv_destroy failed");
        g_instance = NULL;
    }
}

int main(int argc, char **argv)
{
    CHECK(argc == 2, "usage: %s <x11-app>", argv[0]);
    const char *app = argv[1];

    run_demo(app, XSV_EXTENSION_RENDER, "render-demo.log", blue_frame_ready,
             "the blue RENDER frame");
    // The blue frame and the demo's X11 read-back agree.
    wait_until(before_readback_logged, "the blue read-back log");
    CHECK(log_contains(g_log_path, "\"event\":\"render_ready\""),
          "the demo did not report a ready RENDER picture");
    CHECK(log_phase_value("before", "\"p0\":") == 0x0000ffu,
          "blue read-back p0 is %#x", log_phase_value("before", "\"p0\":"));
    CHECK(log_phase_value("before", "\"p4\":") == 0x0000ffu,
          "blue read-back p4 is %#x", log_phase_value("before", "\"p4\":"));

    // Keep the blue frame so the drawn frame cannot overwrite the evidence.
    static uint8_t blue_frame[WINDOW_WIDTH * WINDOW_HEIGHT * 4];
    {
        surface_record *record = demo_surface();
        CHECK(record != NULL && record->pixels != NULL, "no blue frame");
        memcpy(blue_frame, record->pixels, sizeof(blue_frame));
    }

    // The operator action draws the smooth red edge.
    ssize_t written = write(g_control, "apply\n", 6);
    CHECK(written == 6, "control write");
    wait_until(drawn_frame_ready, "the drawn RENDER frame");
    wait_until(after_readback_logged, "the drawn read-back log");
    CHECK(log_contains(g_log_path, "\"event\":\"render_applied\""),
          "the demo did not report the trapezoid");
    CHECK(log_phase_value("after", "\"p0\":") == 0x0000ffu,
          "drawn read-back p0 is %#x", log_phase_value("after", "\"p0\":"));
    CHECK(log_phase_value("after", "\"p2\":") == 0x780087u,
          "drawn read-back p2 is %#x", log_phase_value("after", "\"p2\":"));
    CHECK(log_phase_value("after", "\"p4\":") == 0xff0000u,
          "drawn read-back p4 is %#x", log_phase_value("after", "\"p4\":"));
    CHECK(log_count(g_log_path, "\"event\":\"error\"") == 0,
          "the demo saw an X protocol error");
    // Both frames are retained: the blue frame still shows blue where the
    // drawn frame now shows the edge and the interior.
    CHECK(buffer_pixel_is(blue_frame, WINDOW_WIDTH, 2, 4, 0, 0, 255),
          "the retained blue frame lost its edge pixel");
    CHECK(buffer_pixel_is(blue_frame, WINDOW_WIDTH, 4, 4, 0, 0, 255),
          "the retained blue frame lost its interior pixel");
    CHECK(read_leases(), "drawn lease return failed");
    // Closing the demo retires its surface with no protocol errors.
    close_control();
    wait_until(demo_surface_destroyed, "the demo surface to retire");
    finish_demo();

    // The default profile starts the same demo, which reports RENDER absent
    // and sends no RENDER requests.
    run_demo(app, 0, "render-demo-default.log", default_profile_ready,
             "the default-profile demo");
    // The core-only demo never paints blue; it only logs the miss.
    close_control();
    finish_demo();
    CHECK(log_contains("render-demo-default.log",
                       "\"event\":\"render_unavailable\""),
          "the default profile did not report RENDER unavailable");
    CHECK(!log_contains("render-demo-default.log",
                        "\"event\":\"render_ready\""),
          "the default-profile demo sent RENDER requests");
    CHECK(!log_contains("render-demo-default.log",
                        "\"event\":\"render_applied\""),
          "the default-profile demo drew with RENDER");
    CHECK(log_count("render-demo-default.log", "\"event\":\"error\"") == 0,
          "the default-profile demo saw an X protocol error");

    printf("PASS render-demo baseline=blue frames=2 readback=agree drawn="
           "(0,4)blue(2,4)120af087(4,4)red surface=retired "
           "default_profile=unavailable/no-errors\n");
    return 0;
}
