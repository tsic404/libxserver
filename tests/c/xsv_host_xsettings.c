/*
 * Headless unit carrier for the host XSettings service (C-166, AC-170,
 * TC-275).
 *
 * The host here is the same thing the example compositor is: an embedded
 * libxserver instance whose own authenticated X11 client owns the
 * `_XSETTINGS_S0` selection.  The shipped example/src/host-xsettings.c module
 * is compiled into this carrier, so a defect in the module fails here rather
 * than only in a Wayland UAT.
 *
 * A second, independently written X11 client probes the session: it resolves
 * the selection owner, reads the settings property and reads window
 * attributes, first while the owner is live and then after the owner's
 * connection closes.  No Wayland and no wlroots are involved.
 */
#define _POSIX_C_SOURCE 200809L

#include "libxserver.h"
#include "host-xsettings.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#define SCENARIO "xsettings-owner"
#define DISPATCH_UNITS 4096
#define ROOT_WIDTH 1024
#define ROOT_HEIGHT 600
#define MAX_WAIT_ITERATIONS 600

#define OP_GET_WINDOW_ATTRIBUTES 3
#define OP_INTERN_ATOM 16
#define OP_GET_PROPERTY 20
#define OP_GET_SELECTION_OWNER 23

#define ERROR_BAD_WINDOW 3
#define CLASS_INPUT_OUTPUT 1
#define MAP_STATE_UNMAPPED 0
#define SETTINGS_HEADER_BYTES 12u

#define AUTH_NAME "MIT-MAGIC-COOKIE-1"
#define SELECTION_NAME "_XSETTINGS_S0"
#define SETTINGS_NAME "_XSETTINGS_SETTINGS"

static xsv_instance *g_instance;
static struct host_xsettings *g_settings;
static uint32_t g_owner;

static void fail_line(int line, const char *case_name, const char *format, ...) {
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL %s:%d [%s]: ", SCENARIO, line, case_name);
    vfprintf(stderr, format, args);
    fprintf(stderr, "\n");
    va_end(args);
    exit(1);
}

#define CHECK(condition, ...)                                                  \
    do {                                                                       \
        if (!(condition)) {                                                    \
            fail_line(__LINE__, g_case, __VA_ARGS__);                          \
        }                                                                      \
    } while (0)

static const char *g_case = "";

/* ------------------------------------------------------------- host loop */

static bool pump_host(void *context) {
    (void)context;
    for (int index = 0; index < 8; index++) {
        xsv_status status = xsv_dispatch(g_instance, DISPATCH_UNITS);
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
    }
    struct pollfd ready = {.fd = xsv_poll_fd(g_instance), .events = POLLIN};
    return poll(&ready, 1, 0) > 0;
}

static void pump_wait(void) {
    pump_host(NULL);
    struct pollfd poller = {.fd = xsv_poll_fd(g_instance), .events = POLLIN};
    poll(&poller, 1, 5);
}

/* --------------------------------------------------------------- probe */

/*
 * The probe speaks the core protocol directly.  It shares no request builder
 * with the module under test, so a wrong request in host-xsettings.c cannot be
 * mirrored by the probe and pass unnoticed.
 */
struct probe {
    int fd;
    uint32_t root;
    uint16_t sequence;
};

static void probe_put16(uint8_t *out, uint16_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)(value >> 8);
}

static void probe_put32(uint8_t *out, uint32_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)((value >> 8) & 0xffu);
    out[2] = (uint8_t)((value >> 16) & 0xffu);
    out[3] = (uint8_t)(value >> 24);
}

static uint16_t probe_get16(const uint8_t *in) {
    return (uint16_t)((uint16_t)in[0] | ((uint16_t)in[1] << 8));
}

static uint32_t probe_get32(const uint8_t *in) {
    return (uint32_t)in[0] | ((uint32_t)in[1] << 8) | ((uint32_t)in[2] << 16) |
           ((uint32_t)in[3] << 24);
}

static bool probe_read_full(struct probe *probe, uint8_t *buffer, size_t want) {
    size_t have = 0;
    int stalls = 0;
    while (have < want) {
        ssize_t got = read(probe->fd, buffer + have, want - have);
        if (got > 0) {
            have += (size_t)got;
            stalls = 0;
            continue;
        }
        if (got == 0) {
            return false;
        }
        if (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
            return false;
        }
        pump_host(NULL);
        struct pollfd poller = {.fd = probe->fd, .events = POLLIN};
        int ready = poll(&poller, 1, 25);
        if (ready < 0 && errno != EINTR) {
            return false;
        }
        if (ready == 0 && ++stalls > 300) {
            return false;
        }
    }
    return true;
}

static bool probe_write_full(struct probe *probe, const uint8_t *bytes,
                             size_t length) {
    size_t sent = 0;
    int stalls = 0;
    while (sent < length) {
        ssize_t wrote = write(probe->fd, bytes + sent, length - sent);
        if (wrote > 0) {
            sent += (size_t)wrote;
            stalls = 0;
            continue;
        }
        if (wrote < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
            return false;
        }
        pump_host(NULL);
        struct pollfd poller = {.fd = probe->fd, .events = POLLOUT};
        int ready = poll(&poller, 1, 25);
        if (ready < 0 && errno != EINTR) {
            return false;
        }
        if (ready == 0 && ++stalls > 300) {
            return false;
        }
    }
    return true;
}

static uint16_t probe_send(struct probe *probe, const uint8_t *request,
                           size_t length) {
    uint16_t sequence = probe->sequence;
    if (!probe_write_full(probe, request, length)) {
        return 0;
    }
    probe->sequence = (uint16_t)(probe->sequence + 1u);
    return sequence;
}

/*
 * Result of one round trip: 1 for the matching reply, 0 for an X error
 * (its code in *error_code), -1 when the stream failed.
 */
enum probe_result {
    PROBE_REPLY = 1,
    PROBE_ERROR = 0,
    PROBE_FAILED = -1
};

static enum probe_result probe_await(struct probe *probe, uint16_t sequence,
                                     uint8_t *reply, size_t reply_capacity,
                                     size_t *reply_length, uint8_t *error_code) {
    for (;;) {
        uint8_t header[32];
        if (!probe_read_full(probe, header, sizeof(header))) {
            return PROBE_FAILED;
        }
        uint8_t kind = (uint8_t)(header[0] & 0x7fu);
        size_t extra = 0;
        if (kind == 1) {
            extra = (size_t)probe_get32(header + 4) * 4u;
        } else if (kind != 0 && (header[0] & 0x80u) != 0) {
            extra = (size_t)probe_get32(header + 4) * 4u;
        }
        if (32u + extra > 4096u) {
            return PROBE_FAILED;
        }
        uint8_t message[4096];
        memcpy(message, header, sizeof(header));
        if (extra > 0 && !probe_read_full(probe, message + 32, extra)) {
            return PROBE_FAILED;
        }
        if (kind == 0) {
            if (error_code != NULL) {
                *error_code = message[1];
            }
            return PROBE_ERROR;
        }
        if (kind != 1) {
            continue;
        }
        if (probe_get16(message + 2) != sequence) {
            continue;
        }
        size_t total = 32u + extra;
        if (total > reply_capacity) {
            return PROBE_FAILED;
        }
        memcpy(reply, message, total);
        if (reply_length != NULL) {
            *reply_length = total;
        }
        return PROBE_REPLY;
    }
}

static bool probe_handshake(struct probe *probe, const uint8_t *cookie,
                            size_t cookie_len) {
    size_t name_length = sizeof(AUTH_NAME) - 1u;
    size_t name_padded = (name_length + 3u) & ~(size_t)3u;
    size_t data_padded = (cookie_len + 3u) & ~(size_t)3u;
    size_t total = 12u + name_padded + data_padded;
    uint8_t *request = calloc(1, total);
    if (request == NULL) {
        return false;
    }
    request[0] = 'l';
    probe_put16(request + 2, 11);
    probe_put16(request + 6, (uint16_t)name_length);
    probe_put16(request + 8, (uint16_t)cookie_len);
    memcpy(request + 12, AUTH_NAME, name_length);
    memcpy(request + 12 + name_padded, cookie, cookie_len);
    bool written = probe_write_full(probe, request, total);
    free(request);
    if (!written) {
        return false;
    }

    uint8_t header[8];
    if (!probe_read_full(probe, header, sizeof(header))) {
        return false;
    }
    size_t rest = (size_t)probe_get16(header + 6) * 4u;
    if (rest < 32u || rest > 65536u) {
        return false;
    }
    uint8_t *message = calloc(1, 8u + rest);
    if (message == NULL) {
        return false;
    }
    memcpy(message, header, sizeof(header));
    bool ok = probe_read_full(probe, message + 8, rest) && message[0] == 1;
    if (ok) {
        uint16_t vendor_length = probe_get16(message + 24);
        size_t vendor_padded = ((size_t)vendor_length + 3u) & ~(size_t)3u;
        size_t formats = message[29];
        size_t screen_start = 40u + vendor_padded + formats * 8u;
        ok = 8u + rest >= screen_start + 40u;
        if (ok) {
            probe->root = probe_get32(message + screen_start);
            probe->sequence = 1;
        }
    }
    free(message);
    return ok;
}

static uint32_t probe_intern_atom(struct probe *probe, const char *name) {
    size_t length = strlen(name);
    size_t padded = (length + 3u) & ~(size_t)3u;
    size_t total = 8u + padded;
    uint8_t request[128];
    if (total > sizeof(request)) {
        return 0;
    }
    memset(request, 0, sizeof(request));
    request[0] = OP_INTERN_ATOM;
    probe_put16(request + 2, (uint16_t)(total / 4u));
    probe_put16(request + 4, (uint16_t)length);
    memcpy(request + 8, name, length);
    uint16_t sequence = probe_send(probe, request, total);
    if (sequence == 0) {
        return 0;
    }
    uint8_t reply[64];
    if (probe_await(probe, sequence, reply, sizeof(reply), NULL, NULL) !=
        PROBE_REPLY) {
        return 0;
    }
    return probe_get32(reply + 8);
}

static uint32_t probe_selection_owner(struct probe *probe, uint32_t selection) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_SELECTION_OWNER;
    probe_put16(request + 2, 2);
    probe_put32(request + 4, selection);
    uint16_t sequence = probe_send(probe, request, sizeof(request));
    if (sequence == 0) {
        return 0;
    }
    uint8_t reply[64];
    if (probe_await(probe, sequence, reply, sizeof(reply), NULL, NULL) !=
        PROBE_REPLY) {
        return 0;
    }
    return probe_get32(reply + 8);
}

static enum probe_result probe_window_attributes(struct probe *probe,
                                                 uint32_t window,
                                                 uint8_t *class_out,
                                                 uint8_t *map_state_out,
                                                 uint8_t *error_code) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_WINDOW_ATTRIBUTES;
    probe_put16(request + 2, 2);
    probe_put32(request + 4, window);
    uint16_t sequence = probe_send(probe, request, sizeof(request));
    if (sequence == 0) {
        return PROBE_FAILED;
    }
    uint8_t reply[64];
    enum probe_result result =
        probe_await(probe, sequence, reply, sizeof(reply), NULL, error_code);
    if (result == PROBE_REPLY) {
        if (class_out != NULL) {
            *class_out = reply[12];
        }
        if (map_state_out != NULL) {
            *map_state_out = reply[26];
        }
    }
    return result;
}

struct property_view {
    uint8_t format;
    uint32_t type;
    uint32_t bytes_after;
    uint32_t value_len;
    uint8_t value[32];
};

static enum probe_result probe_property(struct probe *probe, uint32_t window,
                                        uint32_t property, uint32_t type,
                                        struct property_view *view,
                                        uint8_t *error_code) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_PROPERTY;
    probe_put16(request + 2, 6);
    probe_put32(request + 4, window);
    probe_put32(request + 8, property);
    probe_put32(request + 12, type);
    probe_put32(request + 16, 0); /* offset */
    probe_put32(request + 20, 4); /* enough for the empty-settings header */
    uint16_t sequence = probe_send(probe, request, sizeof(request));
    if (sequence == 0) {
        return PROBE_FAILED;
    }
    uint8_t reply[128];
    size_t reply_length = 0;
    enum probe_result result = probe_await(probe, sequence, reply, sizeof(reply),
                                           &reply_length, error_code);
    if (result == PROBE_REPLY) {
        view->format = reply[1];
        view->type = probe_get32(reply + 8);
        view->bytes_after = probe_get32(reply + 12);
        view->value_len = probe_get32(reply + 16);
        size_t available = reply_length > 32u ? reply_length - 32u : 0u;
        size_t copy = view->value_len;
        if (copy > sizeof(view->value)) {
            copy = sizeof(view->value);
        }
        if (copy > available) {
            copy = available;
        }
        memset(view->value, 0, sizeof(view->value));
        memcpy(view->value, reply + 32, copy);
    }
    return result;
}

/* -------------------------------------------------------------- the cases */

static void case_owner__resolves_to_a_live_window(struct probe *probe) {
    uint32_t selection = probe_intern_atom(probe, SELECTION_NAME);
    CHECK(selection != 0, "the probe could not intern %s", SELECTION_NAME);
    g_owner = probe_selection_owner(probe, selection);
    CHECK(g_owner != 0, "%s has no owner", SELECTION_NAME);

    uint8_t class = 0;
    uint8_t map_state = 0;
    CHECK(probe_window_attributes(probe, g_owner, &class, &map_state, NULL) ==
              PROBE_REPLY,
          "owner window %u did not report attributes", g_owner);
    CHECK(class == CLASS_INPUT_OUTPUT, "owner window class %u", class);
    /* A live manager selection window is unmapped; the property is what
     * clients read, not pixels. */
    CHECK(map_state == MAP_STATE_UNMAPPED, "owner window map state %u", map_state);
}

static void case_empty_settings__are_readable_through_the_owner(struct probe *probe) {
    uint32_t settings = probe_intern_atom(probe, SETTINGS_NAME);
    CHECK(settings != 0, "the probe could not intern %s", SETTINGS_NAME);
    struct property_view view;
    memset(&view, 0, sizeof(view));
    CHECK(probe_property(probe, g_owner, settings, settings, &view, NULL) ==
              PROBE_REPLY,
          "%s is not readable", SETTINGS_NAME);
    CHECK(view.format == 8, "%s format %u", SETTINGS_NAME, view.format);
    CHECK(view.type == settings, "%s type %u, expected %u", SETTINGS_NAME,
          view.type, settings);
    CHECK(view.value_len == SETTINGS_HEADER_BYTES,
          "%s has %u bytes, expected the %u-byte empty header", SETTINGS_NAME,
          view.value_len, SETTINGS_HEADER_BYTES);
    CHECK(view.bytes_after == 0, "%s left %u bytes unread", SETTINGS_NAME,
          view.bytes_after);
    CHECK(view.value[0] == 0, "%s byte-order %u", SETTINGS_NAME, view.value[0]);
    CHECK(probe_get32(view.value + 4) == 0, "%s serial is not zero",
          SETTINGS_NAME);
    CHECK(probe_get32(view.value + 8) == 0, "%s lists %u settings, expected none",
          SETTINGS_NAME, probe_get32(view.value + 8));
}

static void case_window_none__reports_bad_window(struct probe *probe) {
    uint8_t error = 0;
    /* C-163: the server never fabricates replies for XID None. */
    CHECK(probe_window_attributes(probe, 0, NULL, NULL, &error) == PROBE_ERROR,
          "attributes of window None answered a reply");
    CHECK(error == ERROR_BAD_WINDOW, "attributes of window None gave error %u",
          error);
    uint32_t settings = probe_intern_atom(probe, SETTINGS_NAME);
    error = 0;
    struct property_view view;
    CHECK(probe_property(probe, 0, settings, settings, &view, &error) ==
              PROBE_ERROR,
          "a property of window None answered a reply");
    CHECK(error == ERROR_BAD_WINDOW, "property of window None gave error %u",
          error);
}

static void case_owner_exit__clears_the_selection(struct probe *probe) {
    uint32_t selection = probe_intern_atom(probe, SELECTION_NAME);
    uint32_t retired_window = g_owner;

    /* Closing the host client's connection is the owner exit the contract
     * names; the session and its other clients stay alive. */
    host_xsettings_close(g_settings);
    g_settings = NULL;

    bool cleared = false;
    for (int attempt = 0; attempt < MAX_WAIT_ITERATIONS; attempt++) {
        if (probe_selection_owner(probe, selection) == 0) {
            cleared = true;
            break;
        }
        pump_wait();
    }
    CHECK(cleared, "ownership did not clear after the owner disconnected");

    uint8_t error = 0;
    CHECK(probe_window_attributes(probe, retired_window, NULL, NULL, &error) ==
              PROBE_ERROR,
          "the retired owner window still answered");
    CHECK(error == ERROR_BAD_WINDOW, "retired owner window gave error %u", error);
}

static void run_case(const char *name, void (*body)(struct probe *),
                     struct probe *probe) {
    g_case = name;
    printf("CASE %s\n", name);
    fflush(stdout);
    body(probe);
}

/* ---------------------------------------------------------------- session */

int main(void) {
    /* A real connection is authenticated: the cookie is the host's, not an
     * empty credential (C-168). */
    static const char cookie_text[] = "xsettings-owner";
    const uint8_t *cookie = (const uint8_t *)cookie_text;
    size_t cookie_len = sizeof(cookie_text) - 1u;

    xsv_config config;
    memset(&config, 0, sizeof(config));
    config.size = XSV_CONFIG_V2_BYTES;
    config.abi_version = XSV_CONFIG_VERSION_EXTENSIONS;
    config.root_width = ROOT_WIDTH;
    config.root_height = ROOT_HEIGHT;
    config.max_clients = 4;
    config.max_request_units = 4096;
    config.max_pixmap_bytes = 8u * 1024u * 1024u;
    config.max_surfaces = 8;
    config.frame_credit = 2;
    config.max_leases = 16;
    config.max_queued_input = 8;
    config.max_output_bytes = 256u * 1024u;
    config.cookie = cookie;
    config.cookie_len = (uint32_t)cookie_len;
    config.enabled_extensions = 0;

    xsv_status status = xsv_create(&config, &g_instance);
    CHECK(status == XSV_OK, "xsv_create returned %d", (int)status);

    /* The host's own settings client. */
    int pair[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0, "socketpair: %s",
          strerror(errno));
    status = xsv_adopt_client(g_instance, pair[0]);
    CHECK(status == XSV_OK, "adopt host returned %d", (int)status);
    g_settings =
        host_xsettings_open(pair[1], cookie, cookie_len, pump_host, NULL);
    CHECK(g_settings != NULL, "host XSettings client failed to open");

    /* An independent X11 client on the same display. */
    int probe_pair[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, probe_pair) == 0,
          "probe socketpair: %s", strerror(errno));
    status = xsv_adopt_client(g_instance, probe_pair[0]);
    CHECK(status == XSV_OK, "adopt probe returned %d", (int)status);
    struct probe probe;
    memset(&probe, 0, sizeof(probe));
    probe.fd = probe_pair[1];
    int probe_flags = fcntl(probe.fd, F_GETFL, 0);
    CHECK(probe_flags >= 0 &&
              fcntl(probe.fd, F_SETFL, probe_flags | O_NONBLOCK) == 0,
          "probe O_NONBLOCK: %s", strerror(errno));
    CHECK(probe_handshake(&probe, cookie, cookie_len),
          "the probe could not complete the setup handshake");

    run_case("owner__resolves_to_a_live_window",
             case_owner__resolves_to_a_live_window, &probe);
    run_case("empty_settings__are_readable_through_the_owner",
             case_empty_settings__are_readable_through_the_owner, &probe);
    run_case("window_none__reports_bad_window",
             case_window_none__reports_bad_window, &probe);
    run_case("owner_exit__clears_the_selection",
             case_owner_exit__clears_the_selection, &probe);

    close(probe.fd);
    if (g_settings != NULL) {
        host_xsettings_close(g_settings);
        g_settings = NULL;
    }
    status = xsv_stop(g_instance);
    CHECK(status == XSV_OK, "xsv_stop returned %d", (int)status);
    status = xsv_destroy(g_instance);
    CHECK(status == XSV_OK, "xsv_destroy returned %d", (int)status);
    printf("PASS " SCENARIO "\n");
    return 0;
}
