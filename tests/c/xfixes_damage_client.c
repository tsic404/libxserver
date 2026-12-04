/*
 * Independent C client for the XFIXES region + DAMAGE 1.1 UAT.
 *
 * It speaks the declared protocol directly over the host's adopted Unix
 * socket: authenticated setup, XFIXES region clipping of a core fill, DAMAGE
 * notification, acknowledgment, and a clean exit.  No Present, libX11, or
 * libxcb is involved.
 *
 * `--expect-missing` runs against a core-only instance and requires both
 * extension names to be absent.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#define OP_CREATE_WINDOW 1
#define OP_MAP_WINDOW 8
#define OP_CREATE_GC 55
#define OP_POLY_FILL_RECTANGLE 70
#define OP_GET_IMAGE 73
#define OP_QUERY_EXTENSION 98

#define CW_BACK_PIXEL (1u << 1)
#define GC_FOREGROUND (1u << 2)

#define XFIXES_QUERY_VERSION 0
#define XFIXES_CREATE_REGION 5
#define XFIXES_SUBTRACT_REGION 15
#define XFIXES_FETCH_REGION 19
#define XFIXES_SET_GC_CLIP_REGION 20

#define DAMAGE_QUERY_VERSION 0
#define DAMAGE_CREATE 1
#define DAMAGE_DESTROY 2
#define DAMAGE_SUBTRACT 3

#define DAMAGE_LEVEL_DELTA 1
#define MORE_BIT 0x80

#define WINDOW_SIZE 100
#define BLOCK_X 10
#define BLOCK_Y 10
#define BLOCK_SIZE 60
#define HOLE_X 20
#define HOLE_Y 20
#define HOLE_SIZE 10

static int fd = -1;
static uint32_t base_xid;
static uint32_t root;
static uint8_t byte_order;

static void fail(const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "CLIENT FAIL: ");
    vfprintf(stderr, format, args);
    fprintf(stderr, "\n");
    va_end(args);
    exit(1);
}

#define CHECK(condition, ...)                                                  \
    do {                                                                       \
        if (!(condition)) {                                                    \
            fail(__VA_ARGS__);                                                 \
        }                                                                      \
    } while (0)

static uint16_t get16(const uint8_t *bytes)
{
    return byte_order == 'l' ? (uint16_t)(bytes[0] | bytes[1] << 8)
                             : (uint16_t)(bytes[0] << 8 | bytes[1]);
}

static uint32_t get32(const uint8_t *bytes)
{
    return byte_order == 'l'
               ? (uint32_t)bytes[0] | (uint32_t)bytes[1] << 8 |
                     (uint32_t)bytes[2] << 16 | (uint32_t)bytes[3] << 24
               : (uint32_t)bytes[0] << 24 | (uint32_t)bytes[1] << 16 |
                     (uint32_t)bytes[2] << 8 | (uint32_t)bytes[3];
}

static void put16(uint8_t *bytes, uint16_t value)
{
    if (byte_order == 'l') {
        bytes[0] = (uint8_t)value;
        bytes[1] = (uint8_t)(value >> 8);
    } else {
        bytes[0] = (uint8_t)(value >> 8);
        bytes[1] = (uint8_t)value;
    }
}

static void put32(uint8_t *bytes, uint32_t value)
{
    if (byte_order == 'l') {
        bytes[0] = (uint8_t)value;
        bytes[1] = (uint8_t)(value >> 8);
        bytes[2] = (uint8_t)(value >> 16);
        bytes[3] = (uint8_t)(value >> 24);
    } else {
        bytes[0] = (uint8_t)(value >> 24);
        bytes[1] = (uint8_t)(value >> 16);
        bytes[2] = (uint8_t)(value >> 8);
        bytes[3] = (uint8_t)value;
    }
}

static void write_all(const uint8_t *bytes, size_t length)
{
    size_t written = 0;
    while (written < length) {
        ssize_t count = write(fd, bytes + written, length - written);
        CHECK(count > 0, "write: %s", strerror(errno));
        written += (size_t)count;
    }
}

static int read_exact(uint8_t *bytes, size_t length, int timeout_ms)
{
    size_t filled = 0;
    while (filled < length) {
        struct pollfd poller = {.fd = fd, .events = POLLIN};
        int ready = poll(&poller, 1, timeout_ms);
        if (ready == 0) {
            return 0;
        }
        CHECK(ready > 0, "poll: %s", strerror(errno));
        ssize_t count = read(fd, bytes + filled, length - filled);
        CHECK(count > 0, "read: %s", strerror(errno));
        filled += (size_t)count;
    }
    return 1;
}

/* Read one packet: a 32-byte event/error, or a reply plus its body. */
static int read_packet(uint8_t *buffer, size_t capacity, int timeout_ms)
{
    if (!read_exact(buffer, 8, timeout_ms)) {
        return 0;
    }
    size_t length = 32;
    if (buffer[0] == 1) {
        uint32_t extra = get32(buffer + 4);
        length = 32 + (size_t)extra * 4;
    }
    CHECK(length <= capacity, "packet too large");
    if (length > 8) {
        CHECK(read_exact(buffer + 8, length - 8, 5000), "truncated packet");
    }
    return (int)length;
}

static void check_error(const uint8_t *packet)
{
    if (packet[0] != 0) {
        return;
    }
    fail("X error code %u bad %#x major %u minor %u", packet[1],
         get32(packet + 4), packet[10], get16(packet + 8));
}

/* Send a request and wait for its reply, collecting events in between. */
static int roundtrip(const uint8_t *request, size_t length, uint8_t *reply,
                     size_t capacity, void (*on_event)(const uint8_t *))
{
    write_all(request, length);
    for (;;) {
        int got = read_packet(reply, capacity, 5000);
        CHECK(got > 0, "timed out waiting for a reply");
        if (reply[0] == 1) {
            return got;
        }
        if (reply[0] == 0) {
            check_error(reply);
        }
        if (on_event != NULL) {
            on_event(reply);
        }
    }
}

static void send_void(const uint8_t *request, size_t length)
{
    write_all(request, length);
}

static void expect_clean(void)
{
    uint8_t packet[512];
    int got = read_packet(packet, sizeof(packet), 200);
    if (got > 0) {
        check_error(packet);
        fail("unexpected packet type %u", packet[0]);
    }
}

static uint32_t xid(uint32_t index)
{
    return base_xid | index;
}

static void connect_display(const char *path, const uint8_t *cookie,
                            size_t cookie_len)
{
    byte_order = 'l';
    fd = socket(AF_UNIX, SOCK_STREAM, 0);
    CHECK(fd >= 0, "socket: %s", strerror(errno));
    struct sockaddr_un address;
    memset(&address, 0, sizeof(address));
    address.sun_family = AF_UNIX;
    snprintf(address.sun_path, sizeof(address.sun_path), "%s", path);
    CHECK(connect(fd, (struct sockaddr *)&address, sizeof(address)) == 0,
          "connect: %s", strerror(errno));

    uint8_t setup[256];
    size_t offset = 0;
    setup[offset++] = 'l';
    setup[offset++] = 0;
    put16(setup + offset, 11);
    offset += 2;
    put16(setup + offset, 0);
    offset += 2;
    put16(setup + offset, (uint16_t)strlen("MIT-MAGIC-COOKIE-1"));
    offset += 2;
    put16(setup + offset, (uint16_t)cookie_len);
    offset += 2;
    put16(setup + offset, 0);
    offset += 2;
    memcpy(setup + offset, "MIT-MAGIC-COOKIE-1", strlen("MIT-MAGIC-COOKIE-1"));
    offset += strlen("MIT-MAGIC-COOKIE-1");
    while (offset % 4 != 0) {
        setup[offset++] = 0;
    }
    memcpy(setup + offset, cookie, cookie_len);
    offset += cookie_len;
    while (offset % 4 != 0) {
        setup[offset++] = 0;
    }
    write_all(setup, offset);

    uint8_t head[8];
    CHECK(read_exact(head, sizeof(head), 5000), "setup header");
    CHECK(head[0] == 1, "setup failed: %.*s", 16, head + 8);
    uint16_t units = get16(head + 6);
    static uint8_t setup_reply[8192];
    memcpy(setup_reply, head, 8);
    CHECK(read_exact(setup_reply + 8, units * 4u, 5000), "setup body");
    base_xid = get32(setup_reply + 12);
    uint16_t vendor_len = get16(setup_reply + 24);
    uint8_t formats = setup_reply[29];
    size_t vendor_start = 40;
    size_t formats_start = vendor_start + (size_t)((vendor_len + 3) & ~3u);
    size_t screens_start = formats_start + (size_t)formats * 8;
    root = get32(setup_reply + screens_start);
}

static int query_extension(uint8_t major, const char *name, uint8_t *reply)
{
    (void)major;
    uint8_t request[64];
    size_t name_len = strlen(name);
    size_t padded = (name_len + 3) & ~3u;
    size_t length = (8 + padded) / 4;
    request[0] = OP_QUERY_EXTENSION;
    request[1] = 0;
    put16(request + 2, (uint16_t)length);
    put16(request + 4, (uint16_t)name_len);
    put16(request + 6, 0);
    memcpy(request + 8, name, name_len);
    memset(request + 8 + name_len, 0, padded - name_len);
    roundtrip(request, 8 + padded, reply, 512, NULL);
    return reply[8] != 0;
}

static void query_version(uint8_t major, int is_damage, uint32_t limit_major,
                          uint32_t limit_minor)
{
    uint8_t request[12];
    request[0] = major;
    request[1] = 0;
    put16(request + 2, 3);
    put32(request + 4, limit_major);
    put32(request + 8, limit_minor);
    uint8_t reply[512];
    roundtrip(request, sizeof(request), reply, sizeof(reply), NULL);
    uint32_t got_major = get32(reply + 8);
    uint32_t got_minor = get32(reply + 12);
    (void)is_damage;
    CHECK(got_major == limit_major && got_minor == limit_minor,
          "version reply %u.%u", got_major, got_minor);
}

static void create_region(uint8_t major, uint32_t region, const int16_t *rects,
                          size_t count)
{
    uint8_t request[512];
    size_t units = 2 + 2 * count;
    request[0] = major;
    request[1] = XFIXES_CREATE_REGION;
    put16(request + 2, (uint16_t)units);
    put32(request + 4, region);
    for (size_t index = 0; index < count; index++) {
        int16_t x = rects[index * 4];
        int16_t y = rects[index * 4 + 1];
        uint16_t width = (uint16_t)rects[index * 4 + 2];
        uint16_t height = (uint16_t)rects[index * 4 + 3];
        put16(request + 8 + index * 8, (uint16_t)x);
        put16(request + 8 + index * 8 + 2, (uint16_t)y);
        put16(request + 8 + index * 8 + 4, width);
        put16(request + 8 + index * 8 + 6, height);
    }
    send_void(request, units * 4);
}

int main(int argc, char **argv)
{
    const char *path = NULL;
    const char *cookie = NULL;
    int expect_missing = 0;
    for (int index = 1; index < argc; index++) {
        if (strcmp(argv[index], "--socket") == 0 && index + 1 < argc) {
            path = argv[++index];
        } else if (strcmp(argv[index], "--cookie") == 0 && index + 1 < argc) {
            cookie = argv[++index];
        } else if (strcmp(argv[index], "--expect-missing") == 0) {
            expect_missing = 1;
        }
    }
    CHECK(path != NULL && cookie != NULL, "usage: client --socket P --cookie C");

    uint8_t cookie_bytes[128];
    size_t cookie_length = strlen(cookie) / 2;
    CHECK(cookie_length <= sizeof(cookie_bytes), "cookie too long");
    for (size_t index = 0; index < cookie_length; index++) {
        unsigned value = 0;
        sscanf(cookie + index * 2, "%2x", &value);
        cookie_bytes[index] = (uint8_t)value;
    }
    connect_display(path, cookie_bytes, cookie_length);

    uint8_t xfixes_reply[512];
    uint8_t damage_reply[512];
    int has_xfixes = query_extension(0, "XFIXES", xfixes_reply);
    int has_damage = query_extension(0, "DAMAGE", damage_reply);
    if (expect_missing) {
        CHECK(!has_xfixes && !has_damage,
              "core-only profile advertised XFIXES=%d DAMAGE=%d", has_xfixes,
              has_damage);
        close(fd);
        printf("CLIENT core-only names absent\n");
        return 0;
    }
    CHECK(has_xfixes && has_damage, "pair missing");
    uint8_t xfixes = xfixes_reply[9];
    uint8_t damage = damage_reply[9];
    CHECK(xfixes >= 128 && damage >= 128 && xfixes != damage,
          "extension opcodes %u/%u", xfixes, damage);

    query_version(xfixes, 0, 2, 0);
    query_version(damage, 1, 1, 1);

    uint32_t window = xid(0x100);
    uint32_t gc = xid(0x101);
    uint32_t block = xid(0x102);
    uint32_t hole = xid(0x103);
    uint32_t clip = xid(0x104);
    uint32_t parts = xid(0x105);
    uint32_t monitor = xid(0x106);

    /* CreateWindow 100x100, InputOutput, depth 0, visual 0, BackPixel 0. */
    uint8_t request[256];
    memset(request, 0, sizeof(request));
    request[0] = OP_CREATE_WINDOW;
    request[1] = 0;
    put16(request + 2, 9);
    put32(request + 4, window);
    put32(request + 8, root);
    put16(request + 12, 0);
    put16(request + 14, 0);
    put16(request + 16, WINDOW_SIZE);
    put16(request + 18, WINDOW_SIZE);
    put16(request + 20, 0);
    put16(request + 22, 1);
    put32(request + 24, 0);
    put32(request + 28, CW_BACK_PIXEL);
    put32(request + 32, 0);
    send_void(request, 36);

    request[0] = OP_MAP_WINDOW;
    request[1] = 0;
    put16(request + 2, 2);
    put32(request + 4, window);
    send_void(request, 8);

    request[0] = OP_CREATE_GC;
    request[1] = 0;
    put16(request + 2, 5);
    put32(request + 4, gc);
    put32(request + 8, window);
    put32(request + 12, GC_FOREGROUND);
    put32(request + 16, 0xFFFFFF);
    send_void(request, 20);

    int16_t block_rect[4] = {BLOCK_X, BLOCK_Y, BLOCK_SIZE, BLOCK_SIZE};
    create_region(xfixes, block, block_rect, 1);
    int16_t hole_rect[4] = {HOLE_X, HOLE_Y, HOLE_SIZE, HOLE_SIZE};
    create_region(xfixes, hole, hole_rect, 1);
    create_region(xfixes, clip, NULL, 0);
    create_region(xfixes, parts, NULL, 0);
    /* SubtractRegion block - hole -> clip. */
    memset(request, 0, sizeof(request));
    request[0] = xfixes;
    request[1] = XFIXES_SUBTRACT_REGION;
    put16(request + 2, 4);
    put32(request + 4, block);
    put32(request + 8, hole);
    put32(request + 12, clip);
    send_void(request, 16);
    /* SetGCClipRegion(gc, clip, 0, 0). */
    request[0] = xfixes;
    request[1] = XFIXES_SET_GC_CLIP_REGION;
    put16(request + 2, 4);
    put32(request + 4, gc);
    put32(request + 8, clip);
    put16(request + 12, 0);
    put16(request + 14, 0);
    send_void(request, 16);

    /* DAMAGE Create at DeltaRectangles. */
    request[0] = damage;
    request[1] = DAMAGE_CREATE;
    put16(request + 2, 4);
    put32(request + 4, monitor);
    put32(request + 8, window);
    request[12] = DAMAGE_LEVEL_DELTA;
    send_void(request, 16);

    /* The initial report covers the visible window interior; drain it. */
    int initial_events = 0;
    uint32_t initial_sequence = 0;
    for (;;) {
        uint8_t packet[64];
        int got = read_packet(packet, sizeof(packet), 5000);
        CHECK(got == 32, "initial packet length %d", got);
        check_error(packet);
        CHECK(packet[0] == damage_reply[10], "unexpected event type %u",
              packet[0]);
        initial_events++;
        initial_sequence = packet[2] | packet[3] << 8;
        if ((packet[1] & MORE_BIT) == 0) {
            break;
        }
    }
    CHECK(initial_events >= 1, "no initial damage");

    /* Clear the accumulated initial damage. */
    request[0] = damage;
    request[1] = DAMAGE_SUBTRACT;
    put16(request + 2, 4);
    put32(request + 4, monitor);
    put32(request + 8, 0);
    put32(request + 12, 0);
    send_void(request, 16);

    /* Clip a full-window fill and collect the notification. */
    memset(request, 0, sizeof(request));
    request[0] = OP_POLY_FILL_RECTANGLE;
    request[1] = 0;
    put16(request + 2, 5);
    put32(request + 4, window);
    put32(request + 8, gc);
    put16(request + 12, 0);
    put16(request + 14, 0);
    put16(request + 16, WINDOW_SIZE);
    put16(request + 18, WINDOW_SIZE);
    send_void(request, 20);

    int report_events = 0;
    int covers_hole = 0;
    uint32_t report_sequence = 0;
    for (;;) {
        uint8_t packet[64];
        int got = read_packet(packet, sizeof(packet), 5000);
        CHECK(got == 32, "report packet length %d", got);
        check_error(packet);
        CHECK(packet[0] == damage_reply[10], "unexpected event type %u",
              packet[0]);
        int16_t x = (int16_t)get16(packet + 16);
        int16_t y = (int16_t)get16(packet + 18);
        uint16_t width = get16(packet + 20);
        uint16_t height = get16(packet + 22);
        CHECK(x >= BLOCK_X && y >= BLOCK_Y &&
                  x + width <= BLOCK_X + BLOCK_SIZE &&
                  y + height <= BLOCK_Y + BLOCK_SIZE,
              "event outside the clip: %d,%d %ux%u", x, y, width, height);
        if (x < HOLE_X + HOLE_SIZE && x + width > HOLE_X && y < HOLE_Y + HOLE_SIZE &&
            y + height > HOLE_Y) {
            covers_hole = 1;
        }
        report_events++;
        report_sequence = packet[2] | packet[3] << 8;
        if ((packet[1] & MORE_BIT) == 0) {
            break;
        }
    }
    CHECK(report_events >= 1, "no damage for the clipped fill");
    CHECK(!covers_hole, "a reported area covered the clip hole");
    CHECK(report_sequence > initial_sequence, "report sequence did not advance");

    /* Read back the clipped fill and compare with the clip contract. */
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_IMAGE;
    request[1] = 2;
    put16(request + 2, 5);
    put32(request + 4, window);
    put16(request + 8, 0);
    put16(request + 10, 0);
    put16(request + 12, WINDOW_SIZE);
    put16(request + 14, WINDOW_SIZE);
    put32(request + 16, 0xFFFFFFFF);
    static uint8_t reply[65536];
    int reply_length = roundtrip(request, 20, reply, sizeof(reply), NULL);
    CHECK(reply_length >= 32 + WINDOW_SIZE * WINDOW_SIZE * 4,
          "short GetImage reply %d", reply_length);
    const uint8_t *pixels = reply + 32;
    #define PIXEL(x, y) (get32(pixels + ((size_t)(y) * WINDOW_SIZE + (x)) * 4) & 0xFFFFFF)
    CHECK(PIXEL(BLOCK_X + 1, BLOCK_Y + 1) == 0xFFFFFF, "clip interior not painted");
    CHECK(PIXEL(HOLE_X + 1, HOLE_Y + 1) == 0, "clip hole painted");
    CHECK(PIXEL(0, 0) == 0, "outside the clip painted");

    /* Clear with Subtract, then repaint and require a fresh notification. */
    request[0] = damage;
    request[1] = DAMAGE_SUBTRACT;
    put16(request + 2, 4);
    put32(request + 4, monitor);
    put32(request + 8, 0);
    put32(request + 12, parts);
    send_void(request, 16);
    /* FetchRegion on parts proves the removed coverage was returned. */
    request[0] = xfixes;
    request[1] = XFIXES_FETCH_REGION;
    put16(request + 2, 2);
    put32(request + 4, parts);
    reply_length = roundtrip(request, 8, reply, sizeof(reply), NULL);
    CHECK(reply_length >= 32, "short FetchRegion reply");
    uint32_t region_units = get32(reply + 4);
    CHECK(region_units >= 2, "parts was empty after a partial repair");

    /* Repaint the same area. */
    request[0] = OP_POLY_FILL_RECTANGLE;
    request[1] = 0;
    put16(request + 2, 5);
    put32(request + 4, window);
    put32(request + 8, gc);
    put16(request + 12, 0);
    put16(request + 14, 0);
    put16(request + 16, WINDOW_SIZE);
    put16(request + 18, WINDOW_SIZE);
    send_void(request, 20);
    int fresh = 0;
    for (;;) {
        uint8_t packet[64];
        int got = read_packet(packet, sizeof(packet), 5000);
        CHECK(got == 32, "fresh packet length %d", got);
        check_error(packet);
        CHECK(packet[0] == damage_reply[10], "unexpected event type %u", packet[0]);
        fresh++;
        if ((packet[1] & MORE_BIT) == 0) {
            break;
        }
    }
    CHECK(fresh >= 1, "no fresh report after repair");

    /* Destroy the monitor; a repaint no longer notifies. */
    request[0] = damage;
    request[1] = DAMAGE_DESTROY;
    put16(request + 2, 2);
    put32(request + 4, monitor);
    send_void(request, 8);
    request[0] = OP_POLY_FILL_RECTANGLE;
    request[1] = 0;
    put16(request + 2, 5);
    put32(request + 4, window);
    put32(request + 8, gc);
    put16(request + 12, 0);
    put16(request + 14, 0);
    put16(request + 16, WINDOW_SIZE);
    put16(request + 18, WINDOW_SIZE);
    send_void(request, 20);
    expect_clean();

    close(fd);
    printf("CLIENT clipped draw, damage, repair and cleanup passed\n");
    return 0;
}
