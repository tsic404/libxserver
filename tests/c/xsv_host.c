/*
 * Headless C host for the libxserver v0 ABI.
 *
 * One scenario per executable run (`xsv_host <scenario>`).  The host links the
 * shared library, speaks raw X11 on socketpairs it hands to xsv_adopt_client,
 * and drives the loop exactly the way a compositor does: poll the borrowed
 * descriptor, dispatch a budget, drain versioned events.  It never uses a
 * Wayland session and never links Xorg, Xwayland, or libxcb.
 */
#include "libxserver.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <signal.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static xsv_instance *g_instance;
static const char *g_scenario = "?";
static int g_small_socket_buffers;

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
            fail_line(__LINE__, __VA_ARGS__);                                   \
        }                                                                      \
    } while (0)

/* --------------------------------------------------------------- candidates */

typedef struct {
    xsv_event event;
    uint64_t token;
    const uint8_t *pixels;
    int is_frame;
} captured;

#define MAX_CAPTURED 64
static captured g_captured[MAX_CAPTURED];
static int g_captured_count;

static void dispatch_all(void)
{
    for (int i = 0; i < 8; i++) {
        xsv_status status = xsv_dispatch(g_instance, 4096);
        CHECK(status == XSV_OK, "dispatch returned %d", (int)status);
    }
}

static void captured_reset(void)
{
    g_captured_count = 0;
}

static void captured_release_except(uint64_t keep)
{
    for (int i = 0; i < g_captured_count; i++) {
        if (g_captured[i].is_frame && g_captured[i].token != keep) {
            xsv_frame_done(g_instance, g_captured[i].token, XSV_PRESENTED);
        }
    }
    captured_reset();
}

static void captured_release_all(void)
{
    for (int i = 0; i < g_captured_count; i++) {
        if (g_captured[i].is_frame) {
            xsv_frame_done(g_instance, g_captured[i].token, XSV_PRESENTED);
        }
    }
    captured_reset();
}

/* Drain queued host events into the capture array.  Frames stay leased until
 * the scenario returns their tokens. */
static void capture_events(void)
{
    while (1) {
        captured slot;
        memset(&slot, 0, sizeof(slot));
        slot.event.header.size = sizeof(xsv_event);
        slot.event.header.abi_version = xsv_abi_version();
        xsv_status status = xsv_next_event(g_instance, &slot.event);
        if (status == XSV_AGAIN) {
            return;
        }
        CHECK(status == XSV_OK, "next_event returned %d", (int)status);
        CHECK(g_captured_count < MAX_CAPTURED, "capture overflow");
        if (slot.event.header.tag == XSV_EVENT_FRAME) {
            slot.is_frame = 1;
            slot.token = slot.event.data.frame.token;
            slot.pixels = slot.event.data.frame.pixels;
        }
        g_captured[g_captured_count++] = slot;
    }
}

static captured *find_event(uint32_t tag)
{
    for (int i = 0; i < g_captured_count; i++) {
        if (g_captured[i].event.header.tag == tag) {
            return &g_captured[i];
        }
    }
    return NULL;
}

static captured *find_frame_for(uint64_t surface)
{
    for (int i = 0; i < g_captured_count; i++) {
        if (g_captured[i].is_frame && g_captured[i].event.header.surface == surface) {
            return &g_captured[i];
        }
    }
    return NULL;
}

/* --------------------------------------------------------------- X11 client */

typedef struct {
    int fd;
    int big_endian;
    uint16_t sequence;
    uint32_t base;
    uint32_t mask;
    uint32_t root;
    uint16_t width;
    uint16_t height;
} xclient;

static uint16_t be16(int be, const uint8_t *bytes)
{
    return be ? (uint16_t)((bytes[0] << 8) | bytes[1])
              : (uint16_t)((bytes[1] << 8) | bytes[0]);
}

static uint32_t be32(int be, const uint8_t *bytes)
{
    if (be) {
        return ((uint32_t)bytes[0] << 24) | ((uint32_t)bytes[1] << 16) |
               ((uint32_t)bytes[2] << 8) | bytes[3];
    }
    return ((uint32_t)bytes[3] << 24) | ((uint32_t)bytes[2] << 16) |
           ((uint32_t)bytes[1] << 8) | bytes[0];
}

static void put16(xclient *client, uint8_t *out, uint16_t value)
{
    if (client->big_endian) {
        out[0] = (uint8_t)(value >> 8);
        out[1] = (uint8_t)value;
    } else {
        out[1] = (uint8_t)(value >> 8);
        out[0] = (uint8_t)value;
    }
}

static void put32(xclient *client, uint8_t *out, uint32_t value)
{
    if (client->big_endian) {
        out[0] = (uint8_t)(value >> 24);
        out[1] = (uint8_t)(value >> 16);
        out[2] = (uint8_t)(value >> 8);
        out[3] = (uint8_t)value;
    } else {
        out[3] = (uint8_t)(value >> 24);
        out[2] = (uint8_t)(value >> 16);
        out[1] = (uint8_t)(value >> 8);
        out[0] = (uint8_t)value;
    }
}

static int wait_readable(int fd, int timeout_ms)
{
    struct pollfd probe;
    probe.fd = fd;
    probe.events = POLLIN;
    probe.revents = 0;
    return poll(&probe, 1, timeout_ms) > 0;
}

static void read_exact(int fd, void *buffer, size_t count)
{
    size_t filled = 0;
    while (filled < count) {
        while (!wait_readable(fd, 2000)) {
            dispatch_all();
        }
        ssize_t got = read(fd, (uint8_t *)buffer + filled, count - filled);
        if (got < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            continue;
        }
        CHECK(got > 0, "client read failed: %s", strerror(errno));
        filled += (size_t)got;
    }
}

static void write_exact(int fd, const void *buffer, size_t count)
{
    size_t written = 0;
    while (written < count) {
        ssize_t wrote = write(fd, (const uint8_t *)buffer + written, count - written);
        if (wrote < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            struct pollfd writable;
            writable.fd = fd;
            writable.events = POLLOUT;
            writable.revents = 0;
            poll(&writable, 1, 100);
            continue;
        }
        CHECK(wrote > 0, "client write failed fd=%d count=%zu (%s)", fd, count, strerror(errno));
        written += (size_t)wrote;
    }
}

static void client_open(xclient *client, int big_endian)
{
    int pair[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair) == 0, "socketpair");
    if (g_small_socket_buffers) {
        int buffer = 1024;
        setsockopt(pair[0], SOL_SOCKET, SO_SNDBUF, &buffer, sizeof(buffer));
        setsockopt(pair[1], SOL_SOCKET, SO_RCVBUF, &buffer, sizeof(buffer));
    }
    memset(client, 0, sizeof(*client));
    client->fd = pair[1];
    client->big_endian = big_endian;
    fcntl(client->fd, F_SETFL, fcntl(client->fd, F_GETFL) | O_NONBLOCK);
    CHECK(xsv_adopt_client(g_instance, pair[0]) == XSV_OK, "adopt failed");

    const char cookie[] = "acceptance-cookie";
    const char name[] = "MIT-MAGIC-COOKIE-1";
    uint8_t setup[64];
    memset(setup, 0, sizeof(setup));
    size_t size = 0;
    setup[size++] = big_endian ? 'B' : 'l';
    setup[size++] = 0;
    put16(client, setup + 2, 11);
    put16(client, setup + 4, 0);
    put16(client, setup + 6, (uint16_t)(sizeof(name) - 1));
    put16(client, setup + 8, (uint16_t)(sizeof(cookie) - 1));
    put16(client, setup + 10, 0);
    size = 12;
    memcpy(setup + size, name, sizeof(name) - 1);
    size += sizeof(name) - 1;
    while (size % 4 != 0) {
        setup[size++] = 0;
    }
    memcpy(setup + size, cookie, sizeof(cookie) - 1);
    size += sizeof(cookie) - 1;
    while (size % 4 != 0) {
        setup[size++] = 0;
    }
    dispatch_all();
    write_exact(client->fd, setup, size);
    dispatch_all();

    uint8_t head[8];
    read_exact(client->fd, head, sizeof(head));
    CHECK(head[0] == 1, "setup status %u", head[0]);
    uint16_t units = be16(big_endian, head + 6);
    uint8_t *body = calloc(1, (size_t)units * 4);
    CHECK(body != NULL, "setup body alloc");
    read_exact(client->fd, body, (size_t)units * 4);
    uint8_t *packet = calloc(1, 8 + (size_t)units * 4);
    memcpy(packet, head, 8);
    memcpy(packet + 8, body, (size_t)units * 4);
    client->base = be32(big_endian, packet + 12);
    client->mask = be32(big_endian, packet + 16);
    uint16_t vendor_len = be16(big_endian, packet + 24);
    uint8_t formats = packet[29];
    size_t vendor_start = 40;
    size_t formats_start = vendor_start + ((vendor_len + 3) & ~3u);
    size_t screens_start = formats_start + (size_t)formats * 8;
    client->root = be32(big_endian, packet + screens_start);
    client->width = be16(big_endian, packet + screens_start + 20);
    client->height = be16(big_endian, packet + screens_start + 22);
    client->sequence = 1;
    free(body);
    free(packet);
}

static void client_send(xclient *client, const uint8_t *bytes, size_t count)
{
    write_exact(client->fd, bytes, count);
}

/* Read 32-byte packets until one has the wanted type. */
static void client_next_event(xclient *client, uint8_t *out, uint8_t wanted)
{
    for (;;) {
        dispatch_all();
        uint8_t packet[32];
        read_exact(client->fd, packet, sizeof(packet));
        if (packet[0] == wanted) {
            memcpy(out, packet, 32);
            return;
        }
        CHECK(packet[0] != 0, "unexpected X error %u", packet[1]);
    }
}

/* Read one reply, skipping any interleaved events.  Returns the whole packet
 * (8-byte header plus the declared extra units). */
static uint8_t *client_reply_alloc(xclient *client, size_t *total)
{
    for (;;) {
        uint8_t head[8];
        read_exact(client->fd, head, sizeof(head));
        if (head[0] == 1) {
            uint32_t units = be32(client->big_endian, head + 4);
            uint8_t *reply = calloc(1, 32 + (size_t)units * 4);
            CHECK(reply != NULL, "reply alloc");
            memcpy(reply, head, 8);
            read_exact(client->fd, reply + 8, 24);
            read_exact(client->fd, reply + 32, (size_t)units * 4);
            if (total != NULL) {
                *total = 32 + (size_t)units * 4;
            }
            return reply;
        }
        CHECK(head[0] != 0, "X error %u seq %u major %u bad %u", head[1], be16(client->big_endian, head + 2), head[10], be32(client->big_endian, head + 4));
        uint8_t rest[24];
        read_exact(client->fd, rest, sizeof(rest));
    }
}

static void client_reply(xclient *client, uint8_t *out)
{
    size_t total = 0;
    uint8_t *reply = client_reply_alloc(client, &total);
    memcpy(out, reply, total);
    free(reply);
}

static uint32_t xid(const xclient *client, uint32_t index)
{
    return client->base | index;
}

static void create_window(xclient *client, uint32_t wid, int x, int y, int width,
                          int height, int override_redirect, uint32_t event_mask)
{
    uint8_t bytes[72];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 1;
    bytes[1] = 0;
    uint32_t mask = 1u << 1; /* BackPixel */
    if (override_redirect) {
        mask |= 1u << 9;
    }
    if (event_mask != 0) {
        mask |= 1u << 11;
    }
    uint16_t units = (uint16_t)((32 + 4 * __builtin_popcount(mask)) / 4);
    put16(client, bytes + 2, units);
    put32(client, bytes + 4, wid);
    put32(client, bytes + 8, client->root);
    put16(client, bytes + 12, (uint16_t)x);
    put16(client, bytes + 14, (uint16_t)y);
    put16(client, bytes + 16, (uint16_t)width);
    put16(client, bytes + 18, (uint16_t)height);
    put16(client, bytes + 20, 0);
    put16(client, bytes + 22, 1); /* InputOutput */
    put32(client, bytes + 24, 0); /* CopyFromParent visual */
    put32(client, bytes + 28, mask);
    uint32_t *values = (uint32_t *)(bytes + 32);
    int slot = 0;
    values[slot++] = 0; /* BackPixel */
    if (override_redirect) {
        values[slot++] = 1;
    }
    if (event_mask != 0) {
        values[slot++] = event_mask;
    }
    client_send(client, bytes, (size_t)units * 4);
    client->sequence++;
}

static void change_event_mask(xclient *client, uint32_t window, uint32_t event_mask)
{
    uint8_t bytes[16];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 2;
    bytes[1] = 0;
    put16(client, bytes + 2, 4);
    put32(client, bytes + 4, window);
    put32(client, bytes + 8, 1u << 11);
    put32(client, bytes + 12, event_mask);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
}

static void map_window(xclient *client, uint32_t window)
{
    uint8_t bytes[8];
    bytes[0] = 8;
    bytes[1] = 0;
    put16(client, bytes + 2, 2);
    put32(client, bytes + 4, window);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
}

static void unmap_window(xclient *client, uint32_t window)
{
    uint8_t bytes[8];
    bytes[0] = 10;
    bytes[1] = 0;
    put16(client, bytes + 2, 2);
    put32(client, bytes + 4, window);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
}

static void destroy_window(xclient *client, uint32_t window)
{
    uint8_t bytes[8];
    bytes[0] = 4;
    bytes[1] = 0;
    put16(client, bytes + 2, 2);
    put32(client, bytes + 4, window);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
}

static void create_gc(xclient *client, uint32_t gc, uint32_t foreground, uint32_t plane_mask)
{
    uint8_t bytes[24];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 55;
    bytes[1] = 0;
    put16(client, bytes + 2, 6);
    put32(client, bytes + 4, gc);
    put32(client, bytes + 8, client->root);
    uint32_t mask = (1u << 2) | (1u << 1); /* Foreground, PlaneMask */
    put32(client, bytes + 12, mask);
    put32(client, bytes + 16, plane_mask);
    put32(client, bytes + 20, foreground);
    client_send(client, bytes, 24);
    client->sequence++;
}

static void poly_fill(xclient *client, uint32_t drawable, uint32_t gc, int x, int y,
                      unsigned width, unsigned height)
{
    uint8_t bytes[16];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 70;
    bytes[1] = 0;
    put16(client, bytes + 2, 5);
    put32(client, bytes + 4, drawable);
    put32(client, bytes + 8, gc);
    put16(client, bytes + 12, (uint16_t)x);
    put16(client, bytes + 14, (uint16_t)y);
    uint8_t more[4];
    put16(client, more + 0, (uint16_t)width);
    put16(client, more + 2, (uint16_t)height);
    client_send(client, bytes, sizeof(bytes));
    client_send(client, more, sizeof(more));
    client->sequence++;
}

static uint8_t *get_geometry(xclient *client, uint32_t drawable)
{
    uint8_t bytes[8];
    bytes[0] = 14;
    bytes[1] = 0;
    put16(client, bytes + 2, 2);
    put32(client, bytes + 4, drawable);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
    uint8_t *reply = calloc(1, 32);
    client_reply(client, reply);
    return reply;
}

static uint8_t *get_image(xclient *client, uint32_t drawable, int x, int y,
                          unsigned width, unsigned height, uint32_t plane_mask,
                          size_t *data_len)
{
    uint8_t bytes[20];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 73;
    bytes[1] = 2; /* ZPixmap */
    put16(client, bytes + 2, 5);
    put32(client, bytes + 4, drawable);
    put16(client, bytes + 8, (uint16_t)x);
    put16(client, bytes + 10, (uint16_t)y);
    put16(client, bytes + 12, (uint16_t)width);
    put16(client, bytes + 14, (uint16_t)height);
    put32(client, bytes + 16, plane_mask);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
    size_t total = 0;
    uint8_t *reply = client_reply_alloc(client, &total);
    *data_len = total;
    return reply;
}

static void set_input_focus(xclient *client, uint32_t focus, uint8_t revert)
{
    uint8_t bytes[12];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 42;
    bytes[1] = revert;
    put16(client, bytes + 2, 3);
    put32(client, bytes + 4, focus);
    put32(client, bytes + 8, 0);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
}

static uint8_t grab_pointer_status(xclient *client, uint32_t window, int owner_events,
                                   uint16_t event_mask)
{
    uint8_t bytes[24];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 26;
    bytes[1] = (uint8_t)(owner_events != 0);
    put16(client, bytes + 2, 6);
    put32(client, bytes + 4, window);
    put16(client, bytes + 8, event_mask);
    bytes[10] = 1; /* Async */
    bytes[11] = 1; /* Async */
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
    uint8_t *reply = calloc(1, 32);
    client_reply(client, reply);
    uint8_t status = reply[1];
    free(reply);
    return status;
}

static void grab_pointer(xclient *client, uint32_t window, int owner_events,
                         uint16_t event_mask)
{
    uint8_t status = grab_pointer_status(client, window, owner_events, event_mask);
    CHECK(status == 0, "grab pointer status %u", status);
}

static void ungrab_pointer(xclient *client)
{
    uint8_t bytes[8];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 27;
    bytes[1] = 0;
    put16(client, bytes + 2, 2);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
}

static void grab_keyboard(xclient *client, uint32_t window)
{
    uint8_t bytes[16];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 31;
    bytes[1] = 0;
    put16(client, bytes + 2, 4);
    put32(client, bytes + 4, window);
    bytes[12] = 1;
    bytes[13] = 1;
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
}

static uint8_t *get_input_focus(xclient *client)
{
    uint8_t bytes[4];
    bytes[0] = 43;
    bytes[1] = 0;
    put16(client, bytes + 2, 1);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
    uint8_t *reply = calloc(1, 32);
    client_reply(client, reply);
    return reply;
}

static uint8_t *query_pointer(xclient *client, uint32_t window)
{
    uint8_t bytes[8];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 38;
    bytes[1] = 0;
    put16(client, bytes + 2, 2);
    put32(client, bytes + 4, window);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
    uint8_t *reply = calloc(1, 32);
    client_reply(client, reply);
    return reply;
}

static uint8_t *query_keymap(xclient *client)
{
    uint8_t bytes[4];
    bytes[0] = 44;
    bytes[1] = 0;
    put16(client, bytes + 2, 1);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
    size_t total = 0;
    uint8_t *reply = client_reply_alloc(client, &total);
    CHECK(total == 40, "QueryKeymap reply length %zu", total);
    return reply;
}

static uint8_t *list_extensions(xclient *client, size_t *total)
{
    uint8_t bytes[4];
    bytes[0] = 99;
    bytes[1] = 0;
    put16(client, bytes + 2, 1);
    client_send(client, bytes, sizeof(bytes));
    client->sequence++;
    return client_reply_alloc(client, total);
}

static uint8_t *query_extension(xclient *client, const char *name)
{
    size_t length = strlen(name);
    size_t units = (8 + length + 3) / 4;
    uint8_t *bytes = calloc(1, units * 4);
    CHECK(bytes != NULL, "QueryExtension alloc");
    bytes[0] = 98;
    bytes[1] = 0;
    put16(client, bytes + 2, (uint16_t)units);
    put16(client, bytes + 4, (uint16_t)length);
    put16(client, bytes + 6, 0);
    memcpy(bytes + 8, name, length);
    client_send(client, bytes, units * 4);
    client->sequence++;
    free(bytes);
    uint8_t *reply = calloc(1, 32);
    CHECK(reply != NULL, "QueryExtension reply alloc");
    client_reply(client, reply);
    return reply;
}

/* Consume one 32-byte packet if one is ready; return its type or -1.
 * Replies here have no trailing data, so every packet is 32 bytes. */
static int poll_packet(xclient *client, int timeout_ms)
{
    struct pollfd probe;
    probe.fd = client->fd;
    probe.events = POLLIN;
    probe.revents = 0;
    if (poll(&probe, 1, timeout_ms) <= 0) {
        return -1;
    }
    uint8_t packet[32];
    read_exact(client->fd, packet, sizeof(packet));
    return packet[0];
}

/* --------------------------------------------------------------- input/pump */

static void activate_at(int x, int y)
{
    xsv_input input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = xsv_abi_version();
    input.kind = XSV_INPUT_ACTIVATE;
    input.x = x;
    input.y = y;
    CHECK(xsv_inject_input(g_instance, &input) == XSV_OK, "activate");
    dispatch_all();
}

static void inject(int kind, int x, int y, uint32_t keycode, uint32_t button)
{
    xsv_input input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = xsv_abi_version();
    input.kind = (uint32_t)kind;
    input.x = x;
    input.y = y;
    input.keycode = keycode;
    input.button = button;
    CHECK(xsv_inject_input(g_instance, &input) == XSV_OK, "inject kind %d", kind);
}

static xsv_status try_inject(int kind, int x, int y, uint32_t keycode, uint32_t button)
{
    xsv_input input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = xsv_abi_version();
    input.kind = (uint32_t)kind;
    input.x = x;
    input.y = y;
    input.keycode = keycode;
    input.button = button;
    return xsv_inject_input(g_instance, &input);
}

/* --------------------------------------------------------------- lifecycle */

static void config_default(xsv_config *config)
{
    memset(config, 0, sizeof(*config));
    config->size = sizeof(*config);
    config->abi_version = xsv_abi_version();
    config->root_width = 320;
    config->root_height = 240;
    config->max_clients = 4;
    config->max_request_units = 4096;
    config->max_pixmap_bytes = 4u * 1024 * 1024;
    config->max_surfaces = 8;
    config->frame_credit = 2;
    config->max_leases = 16;
    config->max_queued_input = 8;
    config->max_output_bytes = 64 * 1024;
    static const uint8_t cookie[] = "acceptance-cookie";
    config->cookie = cookie;
    config->cookie_len = sizeof(cookie) - 1;
}

static void instance_create(const xsv_config *config)
{
    xsv_status status = xsv_create(config, &g_instance);
    CHECK(status == XSV_OK && g_instance != NULL, "create returned %d", (int)status);
}

static void finish_instance(void)
{
    CHECK(xsv_stop(g_instance) == XSV_OK, "stop");
    xsv_status status = xsv_destroy(g_instance);
    CHECK(status == XSV_OK, "destroy returned %d", (int)status);
    g_instance = NULL;
}

/* Create and map a root child, then capture its events. */
static uint32_t make_surface(xclient *client, uint32_t index, int x, int y, int width,
                             int height, int override_redirect, uint32_t event_mask)
{
    uint32_t window = xid(client, index);
    create_window(client, window, x, y, width, height, override_redirect, event_mask);
    map_window(client, window);
    dispatch_all();
    capture_events();
    return window;
}

static void expect_pixel(const uint8_t *pixels, uint32_t width, int x, int y,
                         uint8_t blue, uint8_t green, uint8_t red)
{
    const uint8_t *pixel = pixels + ((size_t)y * width + (size_t)x) * 4;
    CHECK(pixel[0] == blue && pixel[1] == green && pixel[2] == red && pixel[3] == 0,
          "pixel (%d,%d) = %02x%02x%02x%02x, want %02x%02x%02x00", x, y, pixel[0],
          pixel[1], pixel[2], pixel[3], blue, green, red);
}

/* --------------------------------------------------------------- scenarios */

/* AC-12: link the ABI, release the config storage, run a core session. */
static void scenario_core_session(void)
{
    xsv_config config;
    config_default(&config);
    uint8_t *cookie = malloc(config.cookie_len);
    memcpy(cookie, config.cookie, config.cookie_len);
    config.cookie = cookie;
    instance_create(&config);
    memset(&config, 0xa5, sizeof(config));
    memset(cookie, 0xa5, 8);
    free(cookie);

    CHECK(xsv_abi_version() == 1, "abi version");
    CHECK(xsv_poll_fd(g_instance) >= 0, "poll fd");

    xclient client;
    client_open(&client, 0);
    CHECK(client.root != 0 && client.width == 320 && client.height == 240, "setup screen");

    uint32_t window = xid(&client, 1);
    create_window(&client, window, 10, 10, 100, 80, 0, 1u << 17);
    map_window(&client, window);
    dispatch_all();
    capture_events();
    captured_release_all();

    uint8_t *geometry = get_geometry(&client, window);
    CHECK(be16(0, geometry + 16) == 100 && be16(0, geometry + 18) == 80, "geometry %ux%u at %d,%d depth %u", be16(0, geometry + 16), be16(0, geometry + 18), (int16_t)be16(0, geometry + 12), (int16_t)be16(0, geometry + 14), geometry[1]);
    free(geometry);

    uint32_t gc = xid(&client, 2);
    create_gc(&client, gc, 0x00FF0000, 0xFFFFFFFF);
    poly_fill(&client, window, gc, 0, 0, 100, 80);
    dispatch_all();
    capture_events();
    captured_release_all();

    size_t data_len = 0;
    uint8_t *image = get_image(&client, window, 0, 0, 2, 2, 0xFFFFFFFF, &data_len);
    CHECK(data_len >= 16, "image length");
    CHECK(image[32 + 0] == 0 && image[32 + 1] == 0 && image[32 + 2] == 0xFF &&
              image[32 + 3] == 0,
          "image bytes are B,G,R,X");
    free(image);

    destroy_window(&client, window);
    dispatch_all();
    close(client.fd);
    dispatch_all();

    finish_instance();
    printf("PASS core-session\n");
}

/* AC-12: every C-27 entry point exists and is callable. */
static void scenario_abi_entry_points(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    CHECK(xsv_abi_version() == 1, "version");
    CHECK(xsv_poll_fd(g_instance) >= 0, "poll");
    xsv_input short_input;
    memset(&short_input, 0, sizeof(short_input));
    short_input.size = 39; /* full xsv_input is 40 bytes */
    short_input.abi_version = xsv_abi_version();
    short_input.kind = XSV_INPUT_ACTIVATE;
    CHECK(xsv_inject_input(g_instance, &short_input) == XSV_INVALID,
          "short input record was accepted");
    xclient client;
    client_open(&client, 1);
    uint32_t window = xid(&client, 1);
    create_window(&client, window, 0, 0, 32, 32, 0, 1u << 17);
    map_window(&client, window);
    dispatch_all();
    capture_events();
    CHECK(find_event(XSV_EVENT_UPSERT) != NULL, "no upsert");
    captured_release_all();
    close(client.fd);
    finish_instance();
    printf("PASS abi-entry-points\n");
}

/* AC-13: bounded dispatch keeps readiness for remaining work. */
static void scenario_bounded_dispatch(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    uint32_t window = xid(&client, 1);
    create_window(&client, window, 0, 0, 32, 32, 0, 0);
    map_window(&client, window);
    dispatch_all();

    /* Two complete requests already buffered; one budget unit each. */
    uint8_t requests[2][8];
    for (int i = 0; i < 2; i++) {
        memset(requests[i], 0, 8);
        requests[i][0] = 14;
        put16(&client, requests[i] + 2, 2);
        put32(&client, requests[i] + 4, window);
    }
    client_send(&client, requests[0], 8);
    client_send(&client, requests[1], 8);
    CHECK(xsv_dispatch(g_instance, 1) == XSV_OK, "budgeted dispatch");
    struct pollfd descriptor;
    descriptor.fd = xsv_poll_fd(g_instance);
    descriptor.events = POLLIN;
    descriptor.revents = 0;
    CHECK(poll(&descriptor, 1, 0) == 1, "borrowed descriptor lost readiness");
    dispatch_all();
    uint8_t *reply = calloc(1, 32);
    client_reply(&client, reply);
    free(reply);
    reply = calloc(1, 32);
    client_reply(&client, reply);
    free(reply);

    /* Fragment one request across two writes.  A partial frame is not
     * runnable work, so the borrowed descriptor must stay quiet. */
    client_send(&client, requests[0], 4);
    dispatch_all();
    descriptor.revents = 0;
    CHECK(poll(&descriptor, 1, 0) == 0, "partial request renewed readiness");
    client_send(&client, requests[0] + 4, 4);
    dispatch_all();
    reply = calloc(1, 32);
    client_reply(&client, reply);
    free(reply);
    close(client.fd);
    finish_instance();
    printf("PASS bounded-dispatch\n");
}

/* AC-14: capacity/version rejection is inert and a minimum retry succeeds. */
static void scenario_event_buffer_limits(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    uint32_t window = xid(&client, 1);
    create_window(&client, window, 0, 0, 16, 16, 0, 0);
    map_window(&client, window);
    dispatch_all();

    struct {
        xsv_event event;
        uint8_t tail[8];
    } buffer;
    memset(&buffer, 0x5a, sizeof(buffer));
    buffer.event.header.size = sizeof(xsv_event);
    buffer.event.header.abi_version = 77;
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_INVALID, "bad version");
    CHECK(buffer.event.header.tag == 0x5a5a5a5a, "rejection wrote output");
    buffer.event.header.abi_version = xsv_abi_version();
    buffer.event.header.size = XSV_EVENT_UPSERT_BYTES - 1;
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_LIMIT, "short upsert");
    CHECK(buffer.event.header.tag == 0x5a5a5a5a, "limit wrote output");
    buffer.event.header.size = XSV_EVENT_UPSERT_BYTES;
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_OK, "upsert retry");
    CHECK(buffer.event.header.tag == XSV_EVENT_UPSERT, "upsert tag");
    for (size_t i = XSV_EVENT_UPSERT_BYTES; i < sizeof(buffer); i++) {
        CHECK(((uint8_t *)&buffer)[i] == 0x5a, "upsert wrote past minimum");
    }

    memset(&buffer, 0x5a, sizeof(buffer));
    buffer.event.header.size = sizeof(xsv_event);
    buffer.event.header.abi_version = 55;
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_INVALID, "bad frame version");
    buffer.event.header.abi_version = xsv_abi_version();
    buffer.event.header.size = XSV_EVENT_FRAME_BYTES - 1;
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_LIMIT, "short frame");
    CHECK(buffer.event.header.tag == 0x5a5a5a5a, "frame limit wrote output");
    buffer.event.header.size = XSV_EVENT_FRAME_BYTES;
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_OK, "frame retry");
    CHECK(buffer.event.header.tag == XSV_EVENT_FRAME, "frame tag");
    CHECK(buffer.event.data.frame.token != 0, "frame token");
    for (int i = 0; i < 8; i++) {
        CHECK(buffer.tail[i] == 0x5a, "frame wrote past minimum");
    }
    CHECK(xsv_frame_done(g_instance, buffer.event.data.frame.token, XSV_PRESENTED) == XSV_OK,
          "frame return");
    close(client.fd);
    finish_instance();
    printf("PASS event-buffer-limits\n");
}

/* AC-14: one exact-capacity frame read transfers one token, never two. */
static void scenario_exact_capacity_frame(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    uint32_t window = xid(&client, 1);
    create_window(&client, window, 0, 0, 16, 16, 0, 0);
    map_window(&client, window);
    dispatch_all();

    struct {
        xsv_event event;
        uint8_t tail[8];
    } buffer;
    memset(&buffer, 0x33, sizeof(buffer));
    buffer.event.header.size = XSV_EVENT_UPSERT_BYTES;
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_OK, "upsert");
    CHECK(buffer.event.header.tag == XSV_EVENT_UPSERT, "upsert tag");

    memset(&buffer, 0x33, sizeof(buffer));
    buffer.event.header.size = XSV_EVENT_FRAME_BYTES;
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_OK, "frame");
    CHECK(buffer.event.header.tag == XSV_EVENT_FRAME, "frame tag");
    for (int i = 0; i < 8; i++) {
        CHECK(buffer.tail[i] == 0x33, "frame wrote past exact capacity");
    }
    uint64_t token = buffer.event.data.frame.token;
    CHECK(xsv_frame_done(g_instance, token, XSV_PRESENTED) == XSV_OK, "return");

    buffer.event.header.size = sizeof(xsv_event);
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_AGAIN, "frame repeated");
    close(client.fd);
    finish_instance();
    printf("PASS exact-capacity-frame\n");
}

/* AC-15: stop keeps delivered pixels; queued frames are discarded. */
static void scenario_stop_keeps_delivered_pixels(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    uint32_t window = xid(&client, 1);
    create_window(&client, window, 0, 0, 8, 8, 0, 0);
    map_window(&client, window);
    uint32_t gc = xid(&client, 2);
    create_gc(&client, gc, 0x0000FF00, 0xFFFFFFFF);
    poly_fill(&client, window, gc, 0, 0, 8, 8);
    dispatch_all();

    struct {
        xsv_event event;
        uint8_t tail[8];
    } buffer;
    memset(&buffer, 0, sizeof(buffer));
    buffer.event.header.size = XSV_EVENT_UPSERT_BYTES;
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_OK, "upsert");
    memset(&buffer, 0, sizeof(buffer));
    buffer.event.header.size = XSV_EVENT_FRAME_BYTES;
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_OK, "first frame");
    uint64_t held = buffer.event.data.frame.token;
    const uint8_t *pixels = buffer.event.data.frame.pixels;
    uint32_t width = buffer.event.data.frame.width;

    poly_fill(&client, window, gc, 2, 2, 2, 2);
    dispatch_all();
    memset(&buffer, 0, sizeof(buffer));
    buffer.event.header.size = XSV_EVENT_FRAME_BYTES - 1;
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_LIMIT,
          "no queued frame before stop");

    CHECK(xsv_stop(g_instance) == XSV_OK, "stop");
    memset(&buffer, 0, sizeof(buffer));
    buffer.event.header.size = sizeof(xsv_event);
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_AGAIN, "event after stop");
    expect_pixel(pixels, width, 1, 1, 0x00, 0xFF, 0x00);
    CHECK(xsv_frame_done(g_instance, held, XSV_PRESENTED) == XSV_STALE, "retired return");
    CHECK(xsv_frame_done(g_instance, held, XSV_PRESENTED) == XSV_NOT_FOUND, "repeat return");
    CHECK(xsv_destroy(g_instance) == XSV_OK, "destroy after return");
    g_instance = NULL;
    printf("PASS stop-keeps-delivered-pixels\n");
}

/* AC-15: FATAL tears down with leases preserved and readable pixels. */
static void scenario_fatal_teardown(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    uint32_t window = xid(&client, 1);
    create_window(&client, window, 0, 0, 8, 8, 0, 0);
    map_window(&client, window);
    uint32_t gc = xid(&client, 2);
    create_gc(&client, gc, 0x000000FF, 0xFFFFFFFF);
    poly_fill(&client, window, gc, 0, 0, 8, 8);
    dispatch_all();

    struct {
        xsv_event event;
        uint8_t tail[8];
    } buffer;
    memset(&buffer, 0, sizeof(buffer));
    buffer.event.header.size = XSV_EVENT_UPSERT_BYTES;
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_OK, "upsert");
    memset(&buffer, 0, sizeof(buffer));
    buffer.event.header.size = XSV_EVENT_FRAME_BYTES;
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_OK, "frame");
    uint64_t held = buffer.event.data.frame.token;
    const uint8_t *pixels = buffer.event.data.frame.pixels;
    uint8_t before[3] = {pixels[0], pixels[1], pixels[2]};

    poly_fill(&client, window, gc, 1, 1, 1, 1);
    dispatch_all();
    memset(&buffer, 0, sizeof(buffer));
    buffer.event.header.size = XSV_EVENT_FRAME_BYTES - 1;
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_LIMIT,
          "no queued frame before FATAL");

    int poll_fd = xsv_poll_fd(g_instance);
    CHECK(poll_fd >= 0, "poll fd");
    close(poll_fd);
    CHECK(xsv_dispatch(g_instance, 1) == XSV_FATAL, "dispatch did not report FATAL");
    memset(&buffer, 0, sizeof(buffer));
    buffer.event.header.size = sizeof(xsv_event);
    buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &buffer.event) == XSV_FATAL, "event read not FATAL");
    CHECK(pixels[0] == before[0] && pixels[1] == before[1] && pixels[2] == before[2],
          "delivered pixels changed");
    CHECK(xsv_frame_done(g_instance, held, XSV_PRESENTED) == XSV_STALE, "stale return");
    CHECK(xsv_frame_done(g_instance, held, XSV_PRESENTED) == XSV_NOT_FOUND, "repeat");
    CHECK(xsv_stop(g_instance) == XSV_OK, "stop after fatal");
    CHECK(xsv_destroy(g_instance) == XSV_OK, "destroy");
    g_instance = NULL;
    printf("PASS fatal-teardown\n");
}

/* AC-16: old tokens never affect a replacement surface. */
static void scenario_replacement_surface_tokens(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    uint32_t window = xid(&client, 1);
    create_window(&client, window, 0, 0, 8, 8, 0, 0);
    map_window(&client, window);
    dispatch_all();
    capture_events();
    captured *first_upsert = find_event(XSV_EVENT_UPSERT);
    CHECK(first_upsert != NULL, "no upsert");
    uint64_t old_surface = first_upsert->event.header.surface;
    captured *first_frame = find_frame_for(old_surface);
    CHECK(first_frame != NULL, "no frame");
    uint64_t old_token = first_frame->token;
    const uint8_t *old_pixels = first_frame->pixels;
    (void)old_pixels;
    captured_release_except(old_token);

    destroy_window(&client, window);
    dispatch_all();
    capture_events();
    CHECK(find_event(XSV_EVENT_DESTROY) != NULL, "no destroy");

    create_window(&client, window, 0, 0, 8, 8, 0, 0);
    map_window(&client, window);
    dispatch_all();
    capture_events();
    captured *second_upsert = find_event(XSV_EVENT_UPSERT);
    CHECK(second_upsert != NULL, "no replacement upsert");
    uint64_t new_surface = second_upsert->event.header.surface;
    CHECK(new_surface != old_surface, "surface identity was reused");
    captured_release_except(old_token);

    uint32_t gc = xid(&client, 2);
    create_gc(&client, gc, 0x00ABCDEF, 0xFFFFFFFF);
    poly_fill(&client, window, gc, 0, 0, 8, 8);
    dispatch_all();
    capture_events();
    captured *new_frame = find_frame_for(new_surface);
    CHECK(new_frame != NULL, "replacement frame missing");
    CHECK(new_frame->token != old_token, "frame token reused");

    CHECK(xsv_frame_done(g_instance, old_token, XSV_PRESENTED) == XSV_STALE, "old stale");
    CHECK(xsv_frame_done(g_instance, old_token, XSV_PRESENTED) == XSV_NOT_FOUND, "old repeat");
    expect_pixel(new_frame->pixels, new_frame->event.data.frame.width, 0, 0, 0xEF, 0xCD,
                 0xAB);
    CHECK(xsv_frame_done(g_instance, new_frame->token, XSV_PRESENTED) == XSV_OK,
          "replacement return");
    (void)old_pixels;
    close(client.fd);
    finish_instance();
    printf("PASS replacement-surface-tokens\n");
}

/* AC-16: frame format, stride, size, damage, and B/G/R/X bytes. */
static void scenario_frame_format_and_damage(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    uint32_t window = xid(&client, 1);
    create_window(&client, window, 0, 0, 4, 3, 0, 0);
    map_window(&client, window);
    dispatch_all();
    capture_events();
    captured_release_all();

    uint32_t gc = xid(&client, 2);
    create_gc(&client, gc, 0x00112233, 0xFFFFFFFF);
    poly_fill(&client, window, gc, 1, 1, 2, 2);
    dispatch_all();
    capture_events();
    captured *frame = find_event(XSV_EVENT_FRAME);
    CHECK(frame != NULL, "no frame");
    CHECK(frame->event.data.frame.width == 4 && frame->event.data.frame.height == 3,
          "frame size %ux%u", frame->event.data.frame.width, frame->event.data.frame.height);
    CHECK(frame->event.data.frame.stride == 16, "stride %u", frame->event.data.frame.stride);
    CHECK(frame->event.data.frame.length == 48, "length %u", frame->event.data.frame.length);
    CHECK(frame->event.data.frame.format == XSV_FORMAT_BGRX8888, "format");
    CHECK(frame->event.data.frame.damage_count >= 1, "damage missing");
    xsv_rect damage = frame->event.data.frame.damage[0];
    CHECK(damage.x == 1 && damage.y == 1 && damage.width == 2 && damage.height == 2,
          "damage %d,%d %ux%u", damage.x, damage.y, damage.width, damage.height);
    const uint8_t *pixels = frame->event.data.frame.pixels;
    expect_pixel(pixels, 4, 1, 1, 0x33, 0x22, 0x11);
    expect_pixel(pixels, 4, 2, 2, 0x33, 0x22, 0x11);
    expect_pixel(pixels, 4, 0, 0, 0x00, 0x00, 0x00);
    expect_pixel(pixels, 4, 3, 2, 0x00, 0x00, 0x00);
    CHECK(xsv_frame_done(g_instance, frame->token, XSV_PRESENTED) == XSV_OK, "return");
    close(client.fd);
    finish_instance();
    printf("PASS frame-format-and-damage\n");
}

/* AC-17: stacking affects hits; override_redirect grants neither focus nor
 * grab; an active grab keeps routing outside the popup. */
static void scenario_stacking_and_grab_routing(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    activate_at(5, 5);

    uint32_t lower = make_surface(&client, 1, 10, 10, 100, 100, 0, 1u << 2);
    captured_release_all();
    uint32_t upper = make_surface(&client, 2, 10, 10, 100, 100, 0, 1u << 2);
    captured_release_all();

    inject(XSV_INPUT_MOTION, 50, 50, 0, 0);
    inject(XSV_INPUT_BUTTON_PRESS, 50, 50, 0, 1);
    dispatch_all();
    uint8_t event[32];
    client_next_event(&client, event, 4);
    CHECK(be32(0, event + 12) == upper, "top window did not receive the press");
    inject(XSV_INPUT_BUTTON_RELEASE, 50, 50, 0, 1);
    dispatch_all();

    unmap_window(&client, upper);
    dispatch_all();
    capture_events();
    captured_release_all();
    inject(XSV_INPUT_BUTTON_PRESS, 50, 50, 0, 1);
    dispatch_all();
    client_next_event(&client, event, 4);
    CHECK(be32(0, event + 12) == lower, "unmapped window still hit");
    inject(XSV_INPUT_BUTTON_RELEASE, 50, 50, 0, 1);
    dispatch_all();

    uint32_t popup = make_surface(&client, 3, 10, 10, 40, 40, 1, 1u << 2);
    captured_release_all();
    inject(XSV_INPUT_BUTTON_PRESS, 20, 20, 0, 1);
    dispatch_all();
    client_next_event(&client, event, 4);
    CHECK(be32(0, event + 12) == popup, "override popup did not hit");
    inject(XSV_INPUT_BUTTON_RELEASE, 20, 20, 0, 1);
    dispatch_all();

    uint8_t *focus = get_input_focus(&client);
    CHECK(be32(0, focus + 8) == 0, "override popup acquired focus");
    free(focus);

    grab_pointer(&client, popup, 0, 1 << 2);
    dispatch_all();
    inject(XSV_INPUT_BUTTON_PRESS, 200, 150, 0, 1);
    dispatch_all();
    client_next_event(&client, event, 4);
    CHECK(be32(0, event + 12) == popup, "grab did not route outside the popup");
    inject(XSV_INPUT_BUTTON_RELEASE, 200, 150, 0, 1);
    dispatch_all();
    close(client.fd);
    finish_instance();
    printf("PASS stacking-and-grab-routing\n");
}

/* AC-17: unmapping a focused/grab popup follows X11 revert and crossing. */
static void scenario_popup_retirement_revert(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    activate_at(5, 5);
    change_event_mask(&client, client.root, 1u << 21);
    dispatch_all();

    uint32_t base = make_surface(&client, 1, 40, 40, 120, 120, 0, 1u << 2);
    captured_release_all();
    uint32_t popup = make_surface(&client, 2, 50, 50, 40, 40, 1, (1u << 2) | (1u << 21) | (1u << 5));
    captured_release_all();

    set_input_focus(&client, popup, 2 /* Parent */);
    dispatch_all();
    uint8_t event[32];
    client_next_event(&client, event, 9); /* FocusIn */
    CHECK(be32(0, event + 4) == popup, "FocusIn target");

    grab_pointer(&client, popup, 0, (1 << 2) | (1 << 3));
    dispatch_all();
    inject(XSV_INPUT_BUTTON_PRESS, 60, 60, 0, 1);
    dispatch_all();
    client_next_event(&client, event, 4);
    CHECK(be32(0, event + 12) == popup, "grab press target");
    inject(XSV_INPUT_BUTTON_RELEASE, 60, 60, 0, 1);
    dispatch_all();

    unmap_window(&client, popup);
    dispatch_all();
    int saw_focus_out = 0;
    int saw_leave = 0;
    for (;;) {
        struct pollfd probe;
        probe.fd = client.fd;
        probe.events = POLLIN;
        probe.revents = 0;
        if (poll(&probe, 1, 50) <= 0) {
            break;
        }
        read_exact(client.fd, event, sizeof(event));
        if (event[0] == 10 && be32(0, event + 4) == popup) {
            saw_focus_out = 1;
        }
        if (event[0] == 8 && be32(0, event + 12) == popup) {
            saw_leave = 1;
        }
    }
    CHECK(saw_focus_out, "no FocusOut for the retired popup");
    CHECK(saw_leave, "no LeaveNotify for the retired popup");
    uint8_t *focus = get_input_focus(&client);
    CHECK(be32(0, focus + 8) != popup, "focus still on retired popup");
    free(focus);

    inject(XSV_INPUT_BUTTON_PRESS, 60, 60, 0, 1);
    dispatch_all();
    client_next_event(&client, event, 4);
    CHECK(be32(0, event + 12) == base, "retired popup still received input: %u", be32(0, event + 12));
    inject(XSV_INPUT_BUTTON_RELEASE, 60, 60, 0, 1);
    dispatch_all();
    close(client.fd);
    finish_instance();
    printf("PASS popup-retirement-revert\n");
}

/* AC-18: full-queue deactivation releases ordered controls and clears state. */
static void scenario_full_queue_deactivation(void)
{
    xsv_config config;
    config_default(&config);
    config.max_queued_input = 4;
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    activate_at(5, 5);

    uint32_t window = make_surface(&client, 1, 0, 0, 200, 200, 0,
                                   (1u << 0) | (1u << 1) | (1u << 2) | (1u << 3));
    captured_release_all();
    grab_pointer(&client, window, 0, 0xFFFF);
    grab_keyboard(&client, window);
    dispatch_all();
    set_input_focus(&client, window, 0);
    dispatch_all();

    inject(XSV_INPUT_BUTTON_PRESS, 10, 10, 0, 1);
    dispatch_all();
    uint8_t event[32];
    client_next_event(&client, event, 4);
    inject(XSV_INPUT_KEY_PRESS, 10, 10, 64, 0);
    dispatch_all();
    client_next_event(&client, event, 2);

    uint8_t *pointer = query_pointer(&client, window);
    CHECK(be16(0, pointer + 24) == 0x0108, "active pointer mask %04x",
          be16(0, pointer + 24));
    free(pointer);

    for (int i = 0; i < 4; i++) {
        CHECK(try_inject(XSV_INPUT_MOTION, 10 + i, 10, 0, 0) == XSV_OK, "fifo fill");
    }
    CHECK(try_inject(XSV_INPUT_MOTION, 20, 10, 0, 0) == XSV_LIMIT, "fifo limit");
    CHECK(try_inject(XSV_INPUT_ACTIVATE, 10, 10, 0, 0) == XSV_BUSY, "activate while active");
    CHECK(try_inject(XSV_INPUT_DEACTIVATE, 0, 0, 0, 0) == XSV_OK, "full-queue deactivate");
    CHECK(try_inject(XSV_INPUT_ACTIVATE, 10, 10, 0, 0) == XSV_BUSY, "activate while cancelling");
    CHECK(try_inject(XSV_INPUT_BUTTON_PRESS, 10, 10, 0, 1) == XSV_BUSY, "input while cancelling");

    dispatch_all();
    client_next_event(&client, event, 5); /* ButtonRelease first */
    CHECK(event[1] == 1, "button release detail");
    client_next_event(&client, event, 3); /* KeyRelease second */
    CHECK(event[1] == 64, "key release detail");

    uint8_t *focus = get_input_focus(&client);
    CHECK(be32(0, focus + 8) == 0 && focus[1] == 0, "focus/revert not None");
    free(focus);
    pointer = query_pointer(&client, window);
    CHECK(be16(0, pointer + 24) == 0, "inactive pointer mask %04x",
          be16(0, pointer + 24));
    free(pointer);
    uint8_t *keymap = query_keymap(&client);
    for (int i = 0; i < 32; i++) {
        CHECK(keymap[8 + i] == 0, "keymap not empty");
    }
    free(keymap);
    close(client.fd);
    finish_instance();
    printf("PASS full-queue-deactivation\n");
}

/* AC-18: after deactivation only fresh input in a new period routes. */
static void scenario_deactivation_period_isolation(void)
{
    xsv_config config;
    config_default(&config);
    instance_create(&config);
    xclient client;
    client_open(&client, 0);
    activate_at(5, 5);

    uint32_t left = make_surface(&client, 1, 0, 0, 100, 100, 0,
                                   (1u << 0) | (1u << 1) | (1u << 2) | (1u << 3) | (1u << 4) | (1u << 21));
    captured_release_all();
    uint32_t right = make_surface(&client, 2, 200, 0, 100, 100, 0,
                                    (1u << 0) | (1u << 1) | (1u << 2) | (1u << 3) | (1u << 4) | (1u << 21));
    captured_release_all();
    set_input_focus(&client, left, 0);
    dispatch_all();
    uint8_t event[32];
    client_next_event(&client, event, 9); /* FocusIn */

    inject(XSV_INPUT_KEY_PRESS, 10, 10, 50, 0);
    dispatch_all();
    client_next_event(&client, event, 2);
    inject(XSV_INPUT_KEY_RELEASE, 10, 10, 50, 0);
    dispatch_all();
    client_next_event(&client, event, 3);

    /* Queue stale-period input, then deactivate before it is dispatched. */
    CHECK(try_inject(XSV_INPUT_BUTTON_PRESS, 10, 10, 0, 1) == XSV_OK, "queued press");
    CHECK(try_inject(XSV_INPUT_MOTION, 20, 20, 0, 0) == XSV_OK, "queued motion");
    CHECK(try_inject(XSV_INPUT_DEACTIVATE, 0, 0, 0, 0) == XSV_OK, "deactivate");
    dispatch_all();
    for (;;) {
        struct pollfd probe;
        probe.fd = client.fd;
        probe.events = POLLIN;
        probe.revents = 0;
        if (poll(&probe, 1, 50) <= 0) {
            break;
        }
        read_exact(client.fd, event, sizeof(event));
        CHECK(event[0] != 4 && event[0] != 5 && event[0] != 6,
              "old queued input reached a client: type %u", event[0]);
    }

    uint8_t *pointer = query_pointer(&client, left);
    CHECK(be16(0, pointer + 24) == 0, "inactive pointer mask %04x",
          be16(0, pointer + 24));
    free(pointer);

    activate_at(210, 10);
    client_next_event(&client, event, 7); /* EnterNotify in the new period */
    pointer = query_pointer(&client, right);
    CHECK(be16(0, pointer + 24) == 0, "activation restored pressed state");
    free(pointer);
    CHECK(be32(0, event + 12) == right, "enter target %u", be32(0, event + 12));

    inject(XSV_INPUT_BUTTON_PRESS, 210, 10, 0, 1);
    dispatch_all();
    client_next_event(&client, event, 4);
    CHECK(be32(0, event + 12) == right, "fresh press target");
    inject(XSV_INPUT_BUTTON_RELEASE, 210, 10, 0, 1);
    dispatch_all();
    client_next_event(&client, event, 5);

    inject(XSV_INPUT_KEY_PRESS, 210, 10, 50, 0);
    dispatch_all();
    {
        struct pollfd probe;
        probe.fd = client.fd;
        probe.events = POLLIN;
        probe.revents = 0;
        CHECK(poll(&probe, 1, 50) == 0, "keys delivered without focus");
    }
    inject(XSV_INPUT_KEY_RELEASE, 210, 10, 50, 0);
    dispatch_all();

    set_input_focus(&client, right, 0);
    dispatch_all();
    client_next_event(&client, event, 9);
    inject(XSV_INPUT_KEY_PRESS, 210, 10, 50, 0);
    dispatch_all();
    client_next_event(&client, event, 2);
    CHECK(be32(0, event + 12) == right, "key target after focus");
    inject(XSV_INPUT_KEY_RELEASE, 210, 10, 50, 0);
    dispatch_all();
    client_next_event(&client, event, 3);

    inject(XSV_INPUT_BUTTON_RELEASE, 210, 10, 0, 3); /* unmatched release */
    dispatch_all();
    {
        struct pollfd probe;
        probe.fd = client.fd;
        probe.events = POLLIN;
        probe.revents = 0;
        CHECK(poll(&probe, 1, 50) == 0, "unmatched release delivered");
    }
    close(client.fd);
    finish_instance();
    printf("PASS deactivation-period-isolation\n");
}

/* AC-19: admission, storage, surfaces, and slow consumers stay bounded. */
static void scenario_bounded_resources(void)
{
    xsv_config config;
    config_default(&config);
    config.root_width = 64;
    config.root_height = 64;
    config.max_clients = 2;
    config.max_pixmap_bytes = 64 * 64 * 4 + 40 * 40 * 4; /* root + one window */
    config.max_surfaces = 1;
    config.max_output_bytes = 2048;
    config.max_leases = 8;
    instance_create(&config);

    g_small_socket_buffers = 1;
    xclient first;
    client_open(&first, 0);
    g_small_socket_buffers = 0;
    uint32_t window = xid(&first, 1);
    create_window(&first, window, 0, 0, 40, 40, 0, 0);
    map_window(&first, window);
    dispatch_all();
    capture_events();
    captured_release_all();

    xclient second;
    client_open(&second, 1);
    /* Admission bound: the third adopted client is refused, caller keeps it. */
    int pair[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair) == 0, "socketpair");
    if (g_small_socket_buffers) {
        int buffer = 1024;
        setsockopt(pair[0], SOL_SOCKET, SO_SNDBUF, &buffer, sizeof(buffer));
        setsockopt(pair[1], SOL_SOCKET, SO_RCVBUF, &buffer, sizeof(buffer));
    }
    CHECK(xsv_adopt_client(g_instance, pair[0]) == XSV_LIMIT, "admission not bounded");
    close(pair[0]);
    close(pair[1]);

    /* Pixel storage bound: a larger pixmap is refused, state preserved. */
    uint8_t bytes[16];
    memset(bytes, 0, sizeof(bytes));
    bytes[0] = 53;
    bytes[1] = 24;
    put16(&first, bytes + 2, 4);
    put32(&first, bytes + 4, xid(&first, 3));
    put32(&first, bytes + 8, window);
    put16(&first, bytes + 12, 64);
    put16(&first, bytes + 14, 64);
    client_send(&first, bytes, sizeof(bytes));
    first.sequence++;
    dispatch_all();
    uint8_t error[32];
    read_exact(first.fd, error, sizeof(error));
    CHECK(error[0] == 0 && error[1] == 11, "CreatePixmap error %u", error[1]);

    uint8_t *geometry = get_geometry(&first, window);
    CHECK(be16(0, geometry + 16) == 40, "window state lost");
    free(geometry);

    /* Surface identity bound: mapping a second root child is refused. */
    uint32_t extra = xid(&first, 4);
    create_window(&first, extra, 0, 0, 8, 8, 0, 0);
    map_window(&first, extra);
    dispatch_all();
    read_exact(first.fd, error, sizeof(error));
    CHECK(error[0] == 0 && error[1] == 11, "MapWindow surface bound %u", error[1]);
    destroy_window(&first, extra);
    dispatch_all();

    /* Slow consumer: the server disconnects with cleanup instead of growing. */
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = 14;
    put16(&first, request + 2, 2);
    put32(&first, request + 4, window);
    int server_closed = 0;
    for (int i = 0; i < 512 && !server_closed; i++) {
        ssize_t sent = send(first.fd, request, sizeof(request), MSG_NOSIGNAL);
        if (sent < 0 && errno == EPIPE) {
            server_closed = 1;
            break;
        }
        if (sent < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            i--;
        }
        if ((i % 16) == 15) {
            dispatch_all();
        }
    }
    for (int i = 0; i < 4; i++) {
        dispatch_all();
    }
    struct pollfd probe;
    probe.fd = first.fd;
    probe.events = POLLIN;
    probe.revents = 0;
    int readable = poll(&probe, 1, 0) > 0;
    int closed = server_closed;
    if (readable) {
        uint8_t drain[4096];
        ssize_t got = read(first.fd, drain, sizeof(drain));
        closed = got == 0;
    }
    for (int attempt = 0; attempt < 20 && !closed; attempt++) {
        dispatch_all();
        ssize_t got = read(first.fd, bytes, sizeof(bytes));
        if (got == 0) {
            closed = 1;
        } else if (got < 0 && errno != EAGAIN) {
            closed = 1;
        }
    }
    CHECK(closed, "slow consumer was not disconnected");

    xclient fresh;
    client_open(&fresh, 1);
    close(fresh.fd);
    dispatch_all();
    close(second.fd);
    finish_instance();

    /* Second instance: grab ownership, frame credit, and the derived event
     * bound on surface churn. */
    xsv_config churn_config;
    config_default(&churn_config);
    churn_config.root_width = 64;
    churn_config.root_height = 64;
    churn_config.max_clients = 2;
    churn_config.max_pixmap_bytes = 64 * 64 * 4 * 2;
    churn_config.max_surfaces = 2;
    churn_config.frame_credit = 1;
    churn_config.max_leases = 1;
    churn_config.max_output_bytes = 64 * 1024;
    instance_create(&churn_config);

    xclient owner;
    xclient other;
    client_open(&owner, 0);
    client_open(&other, 1);
    activate_at(5, 5);

    /* A grab ends with the client that owns it, even on the root window. */
    grab_pointer(&owner, owner.root, 0, 0xFFFF);
    CHECK(grab_pointer_status(&other, other.root, 0, 0xFFFF) == 1,
          "second client grabbed over an active grab");
    close(owner.fd);
    dispatch_all();
    grab_pointer(&other, other.root, 0, 0xFFFF);
    ungrab_pointer(&other);
    dispatch_all();

    /* One delivered lease blocks new frames; returning it delivers the
     * damage retained while credit was exhausted. */
    uint32_t probe_window = xid(&other, 1);
    create_window(&other, probe_window, 0, 0, 16, 16, 0, 0);
    map_window(&other, probe_window);
    dispatch_all();
    struct {
        xsv_event event;
        uint8_t tail[8];
    } event_buffer;
    memset(&event_buffer, 0, sizeof(event_buffer));
    event_buffer.event.header.size = XSV_EVENT_UPSERT_BYTES;
    event_buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &event_buffer.event) == XSV_OK, "probe upsert");
    memset(&event_buffer, 0, sizeof(event_buffer));
    event_buffer.event.header.size = XSV_EVENT_FRAME_BYTES;
    event_buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &event_buffer.event) == XSV_OK, "initial frame");
    uint64_t first_token = event_buffer.event.data.frame.token;

    uint32_t gc = xid(&other, 2);
    create_gc(&other, gc, 0x00123456, 0xFFFFFFFF);
    poly_fill(&other, probe_window, gc, 0, 0, 8, 8);
    dispatch_all();
    memset(&event_buffer, 0, sizeof(event_buffer));
    event_buffer.event.header.size = XSV_EVENT_FRAME_BYTES - 1;
    event_buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &event_buffer.event) == XSV_AGAIN,
          "frame credit was not exhausted");
    CHECK(xsv_frame_done(g_instance, first_token, XSV_PRESENTED) == XSV_OK,
          "return first lease");
    memset(&event_buffer, 0, sizeof(event_buffer));
    event_buffer.event.header.size = XSV_EVENT_FRAME_BYTES;
    event_buffer.event.header.abi_version = xsv_abi_version();
    CHECK(xsv_next_event(g_instance, &event_buffer.event) == XSV_OK,
          "retained damage was not delivered");
    CHECK(xsv_frame_done(g_instance, event_buffer.event.data.frame.token, XSV_PRESENTED) ==
              XSV_OK,
          "return retained frame");

    /* Surface churn outpaces host drains; processing must stop at the derived
     * event bound and resume after the host reads the queue. */
    uint32_t churn = xid(&other, 10);
    for (int i = 0; i < 80; i++) {
        create_window(&other, churn, 0, 0, 8, 8, 0, 0);
        map_window(&other, churn);
        destroy_window(&other, churn);
        dispatch_all();
    }
    uint8_t geometry_request[8];
    memset(geometry_request, 0, sizeof(geometry_request));
    geometry_request[0] = 14;
    put16(&other, geometry_request + 2, 2);
    put32(&other, geometry_request + 4, probe_window);
    client_send(&other, geometry_request, sizeof(geometry_request));
    dispatch_all();
    int got_reply = 0;
    for (;;) {
        int type = poll_packet(&other, 20);
        if (type < 0) {
            break;
        }
        if (type == 1) {
            got_reply = 1;
        }
    }
    CHECK(!got_reply, "dispatch processed requests past the event bound");
    for (int attempt = 0; attempt < 300 && !got_reply; attempt++) {
        capture_events(); /* drain the host queue to AGAIN */
        captured_release_all();
        for (;;) {
            int type = poll_packet(&other, 0);
            if (type < 0) {
                break;
            }
            if (type == 1) {
                got_reply = 1;
            }
        }
        if (got_reply) {
            break;
        }
        /* Recovery must be driven only by the borrowed descriptor: draining
         * the queue has to restore readiness without an extra dispatch call. */
        struct pollfd ready;
        ready.fd = xsv_poll_fd(g_instance);
        ready.events = POLLIN;
        ready.revents = 0;
        CHECK(poll(&ready, 1, 2000) > 0,
              "borrowed descriptor not ready after the queue drained");
        CHECK(xsv_dispatch(g_instance, 4096) == XSV_OK, "dispatch after readiness");
        for (;;) {
            int type = poll_packet(&other, 5);
            if (type < 0) {
                break;
            }
            if (type == 1) {
                got_reply = 1;
            }
        }
    }
    CHECK(got_reply, "dispatch did not resume after the host drained events");

    close(other.fd);
    finish_instance();
    printf("PASS bounded-resources\n");
}

/* AC-31: the same installed host selects core-only, XC-MISC, then core-only
 * through version 2 of the existing configuration record. */
static void scenario_extension_selection(void)
{
    const uint32_t selections[3] = { 0, XSV_EXTENSION_XC_MISC, 0 };
    for (int index = 0; index < 3; index++) {
        xsv_config config;
        config_default(&config);
        config.abi_version = XSV_CONFIG_VERSION_EXTENSIONS;
        config.size = XSV_CONFIG_V2_BYTES;
        config.enabled_extensions = selections[index];
        instance_create(&config);

        xclient client;
        client_open(&client, 0);
        uint8_t *geometry = get_geometry(&client, client.root);
        CHECK(geometry[0] == 1 && be16(0, geometry + 16) == client.width &&
                  be16(0, geometry + 18) == client.height,
              "selection %u core geometry failed", selections[index]);
        free(geometry);

        int selected = selections[index] != 0;
        size_t total = 0;
        uint8_t *list = list_extensions(&client, &total);
        CHECK(total == (size_t)(32 + (selected ? 8 : 0)),
              "selection %u ListExtensions length %zu", selections[index], total);
        CHECK(list[0] == 1 && list[1] == (uint8_t)(selected ? 1 : 0),
              "selection %u names_len %u", selections[index], list[1]);
        if (selected) {
            CHECK(list[32] == 7 && memcmp(list + 33, "XC-MISC", 7) == 0,
                  "selection %u listed name", selections[index]);
        }
        free(list);

        uint8_t *query = query_extension(&client, "XC-MISC");
        CHECK(query[0] == 1 && query[8] == (uint8_t)(selected ? 1 : 0),
              "selection %u XC-MISC present %u", selections[index], query[8]);
        if (selected) {
            CHECK(query[9] >= 128 && query[10] == 0 && query[11] == 0,
                  "selection %u XC-MISC opcode/bases %u/%u/%u", selections[index],
                  query[9], query[10], query[11]);
        } else {
            CHECK(query[9] == 0 && query[10] == 0 && query[11] == 0,
                  "selection %u zeroed miss %u/%u/%u", selections[index], query[9],
                  query[10], query[11]);
        }
        free(query);

        close(client.fd);
        dispatch_all();
        finish_instance();
    }
    printf("PASS extension-selection\n");
}

int main(int argc, char **argv)
{
    if (argc != 2) {
        fprintf(stderr,
                "usage: %s <scenario>\n"
                "  core-session|abi-entry-points|bounded-dispatch|event-buffer-limits|\n"
                "  exact-capacity-frame|stop-keeps-delivered-pixels|fatal-teardown|\n"
                "  replacement-surface-tokens|frame-format-and-damage|\n"
                "  stacking-and-grab-routing|popup-retirement-revert|\n"
                "  full-queue-deactivation|deactivation-period-isolation|\n"
                "  bounded-resources|extension-selection\n",
                argv[0]);
        return 2;
    }
    signal(SIGPIPE, SIG_IGN);
    g_scenario = argv[1];
    if (strcmp(argv[1], "core-session") == 0) {
        scenario_core_session();
    } else if (strcmp(argv[1], "abi-entry-points") == 0) {
        scenario_abi_entry_points();
    } else if (strcmp(argv[1], "bounded-dispatch") == 0) {
        scenario_bounded_dispatch();
    } else if (strcmp(argv[1], "event-buffer-limits") == 0) {
        scenario_event_buffer_limits();
    } else if (strcmp(argv[1], "exact-capacity-frame") == 0) {
        scenario_exact_capacity_frame();
    } else if (strcmp(argv[1], "stop-keeps-delivered-pixels") == 0) {
        scenario_stop_keeps_delivered_pixels();
    } else if (strcmp(argv[1], "fatal-teardown") == 0) {
        scenario_fatal_teardown();
    } else if (strcmp(argv[1], "replacement-surface-tokens") == 0) {
        scenario_replacement_surface_tokens();
    } else if (strcmp(argv[1], "frame-format-and-damage") == 0) {
        scenario_frame_format_and_damage();
    } else if (strcmp(argv[1], "stacking-and-grab-routing") == 0) {
        scenario_stacking_and_grab_routing();
    } else if (strcmp(argv[1], "popup-retirement-revert") == 0) {
        scenario_popup_retirement_revert();
    } else if (strcmp(argv[1], "full-queue-deactivation") == 0) {
        scenario_full_queue_deactivation();
    } else if (strcmp(argv[1], "deactivation-period-isolation") == 0) {
        scenario_deactivation_period_isolation();
    } else if (strcmp(argv[1], "bounded-resources") == 0) {
        scenario_bounded_resources();
    } else if (strcmp(argv[1], "extension-selection") == 0) {
        scenario_extension_selection();
    } else {
        fprintf(stderr, "unknown scenario %s\n", argv[1]);
        return 2;
    }
    return 0;
}
