#include "common.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <signal.h>
#include <sys/socket.h>
#include <unistd.h>

static pump_proc g_pump;

void x_set_pump(pump_proc pump)
{
    g_pump = pump;
}

static void pump(void)
{
    if (g_pump != NULL) {
        g_pump();
    }
}

void x_fail(const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL: ");
    vfprintf(stderr, format, args);
    fprintf(stderr, "\n");
    va_end(args);
    exit(1);
}

uint16_t x_get16(const xconn *client, const uint8_t *bytes)
{
    return client->big_endian ? (uint16_t)((bytes[0] << 8) | bytes[1])
                              : (uint16_t)((bytes[1] << 8) | bytes[0]);
}

uint32_t x_get32(const xconn *client, const uint8_t *bytes)
{
    if (client->big_endian) {
        return ((uint32_t)bytes[0] << 24) | ((uint32_t)bytes[1] << 16) |
               ((uint32_t)bytes[2] << 8) | bytes[3];
    }
    return ((uint32_t)bytes[3] << 24) | ((uint32_t)bytes[2] << 16) |
           ((uint32_t)bytes[1] << 8) | bytes[0];
}

void x_put16(const xconn *client, uint8_t *bytes, uint16_t value)
{
    if (client->big_endian) {
        bytes[0] = (uint8_t)(value >> 8);
        bytes[1] = (uint8_t)value;
    } else {
        bytes[1] = (uint8_t)(value >> 8);
        bytes[0] = (uint8_t)value;
    }
}

void x_put32(const xconn *client, uint8_t *bytes, uint32_t value)
{
    if (client->big_endian) {
        bytes[0] = (uint8_t)(value >> 24);
        bytes[1] = (uint8_t)(value >> 16);
        bytes[2] = (uint8_t)(value >> 8);
        bytes[3] = (uint8_t)value;
    } else {
        bytes[3] = (uint8_t)(value >> 24);
        bytes[2] = (uint8_t)(value >> 16);
        bytes[1] = (uint8_t)(value >> 8);
        bytes[0] = (uint8_t)value;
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
        if (!wait_readable(fd, 2000)) {
            pump();
            continue;
        }
        ssize_t got = read(fd, (uint8_t *)buffer + filled, count - filled);
        if (got < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            continue;
        }
        if (got <= 0) {
            x_fail("client read failed: %s", got == 0 ? "closed" : strerror(errno));
        }
        filled += (size_t)got;
    }
}

static void write_exact(int fd, const void *buffer, size_t count)
{
    size_t written = 0;
    while (written < count) {
        ssize_t wrote = write(fd, (const uint8_t *)buffer + written, count - written);
        if (wrote < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            pump();
            continue;
        }
        if (wrote <= 0) {
            x_fail("client write failed: %s", strerror(errno));
        }
        written += (size_t)wrote;
    }
}

int x_socketpair(int *client_fd)
{
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair) != 0) {
        x_fail("socketpair: %s", strerror(errno));
    }
    /* A closed endpoint must surface as a failed write, not kill the host. */
    signal(SIGPIPE, SIG_IGN);
    fcntl(pair[1], F_SETFL, fcntl(pair[1], F_GETFL) | O_NONBLOCK);
    *client_fd = pair[1];
    return pair[0];
}

int x_setup(xconn *client, int fd, int big_endian, const uint8_t *name,
            size_t name_len, const uint8_t *data, size_t data_len)
{
    uint8_t setup[512];
    memset(setup, 0, sizeof(setup));
    memset(client, 0, sizeof(*client));
    client->fd = fd;
    client->big_endian = big_endian;
    size_t size = 12;
    setup[0] = big_endian ? 'B' : 'l';
    setup[1] = 0;
    x_put16(client, setup + 2, 11);
    x_put16(client, setup + 4, 0);
    x_put16(client, setup + 6, (uint16_t)name_len);
    x_put16(client, setup + 8, (uint16_t)data_len);
    x_put16(client, setup + 10, 0);
    memcpy(setup + size, name, name_len);
    size += name_len;
    while (size % 4 != 0) {
        setup[size++] = 0;
    }
    memcpy(setup + size, data, data_len);
    size += data_len;
    while (size % 4 != 0) {
        setup[size++] = 0;
    }
    pump();
    write_exact(fd, setup, size);

    uint8_t head[8];
    read_exact(fd, head, sizeof(head));
    uint16_t units = x_get16(client, head + 6);
    uint8_t *body = calloc(1, (size_t)units * 4 + 1);
    if (body == NULL) {
        x_fail("setup body alloc");
    }
    read_exact(fd, body, (size_t)units * 4);
    if (head[0] != 1) {
        free(body);
        return head[0];
    }
    uint8_t *packet = calloc(1, 8 + (size_t)units * 4 + 1);
    if (packet == NULL) {
        x_fail("setup packet alloc");
    }
    memcpy(packet, head, 8);
    memcpy(packet + 8, body, (size_t)units * 4);
    size_t setup_len = 8 + (size_t)units * 4;
    if (setup_len < 40) {
        x_fail("Setup fixed header is truncated (%zu bytes, need 40)", setup_len);
    }
    client->base = x_get32(client, packet + 12);
    client->mask = x_get32(client, packet + 16);
    uint16_t vendor_len = x_get16(client, packet + 24);
    uint8_t formats = packet[29];
    size_t vendor_start = 40;
    size_t formats_start = vendor_start + ((vendor_len + 3) & ~3u);
    size_t screens_start = formats_start + (size_t)formats * 8;
    if (screens_start > setup_len || setup_len - screens_start < 40) {
        x_fail("Setup screen record is truncated (screens start at %zu, packet is %zu bytes)",
               screens_start, setup_len);
    }
    client->root = x_get32(client, packet + screens_start);
    client->width = x_get16(client, packet + screens_start + 20);
    client->height = x_get16(client, packet + screens_start + 22);
    size_t depth_count = packet[screens_start + 39];
    size_t offset = screens_start + 40;
    for (size_t index = 0; index < depth_count; index++) {
        if (offset + 8 > setup_len) {
            x_fail("Setup depth list is truncated");
        }
        uint8_t depth = packet[offset];
        uint16_t visual_count = x_get16(client, packet + offset + 2);
        size_t cursor = offset + 8;
        for (size_t visual_index = 0; visual_index < visual_count;
             visual_index++) {
            if (cursor + 24 > setup_len) {
                x_fail("Setup visual list is truncated");
            }
            if (depth == 32 && !client->depth32_visual.present) {
                xvisual *visual = &client->depth32_visual;
                visual->present = 1;
                visual->id = x_get32(client, packet + cursor);
                visual->visual_class = packet[cursor + 4];
                visual->bits_per_rgb = packet[cursor + 5];
                visual->entries = x_get16(client, packet + cursor + 6);
                visual->red_mask = x_get32(client, packet + cursor + 8);
                visual->green_mask = x_get32(client, packet + cursor + 12);
                visual->blue_mask = x_get32(client, packet + cursor + 16);
                visual->alpha_mask = x_get32(client, packet + cursor + 20);
            }
            cursor += 24;
        }
        offset = cursor;
    }
    free(body);
    free(packet);
    return 1;
}

void x_send(xconn *client, const uint8_t *bytes, size_t count)
{
    pump();
    write_exact(client->fd, bytes, count);
}

uint8_t *x_reply(xconn *client, size_t *total)
{
    for (;;) {
        pump();
        uint8_t head[8];
        read_exact(client->fd, head, sizeof(head));
        if (head[0] == 1) {
            uint32_t units = x_get32(client, head + 4);
            uint8_t *reply = calloc(1, 32 + (size_t)units * 4 + 1);
            if (reply == NULL) {
                x_fail("reply alloc");
            }
            memcpy(reply, head, 8);
            read_exact(client->fd, reply + 8, 24);
            read_exact(client->fd, reply + 32, (size_t)units * 4);
            if (total != NULL) {
                *total = 32 + (size_t)units * 4;
            }
            return reply;
        }
        uint8_t rest[24];
        read_exact(client->fd, rest, sizeof(rest));
        if (head[0] == 0) {
            x_fail("X error %u (major %u)", head[1], rest[2]);
        }
    }
}

uint32_t x_intern(xconn *client, const char *name)
{
    size_t length = strlen(name);
    size_t padded = (length + 3) & ~(size_t)3;
    uint8_t request[8 + 256];
    memset(request, 0, sizeof(request));
    request[0] = 16;
    x_put16(client, request + 2, (uint16_t)((8 + padded) / 4));
    x_put16(client, request + 4, (uint16_t)length);
    memcpy(request + 8, name, length);
    x_send(client, request, 8 + padded);
    size_t total = 0;
    uint8_t *reply = x_reply(client, &total);
    uint32_t atom = x_get32(client, reply + 8);
    free(reply);
    return atom;
}

int x_query_extension(xconn *client, const char *name, uint8_t *major)
{
    size_t length = strlen(name);
    size_t padded = (length + 3) & ~(size_t)3;
    uint8_t request[8 + 256];
    memset(request, 0, sizeof(request));
    request[0] = 98;
    x_put16(client, request + 2, (uint16_t)((8 + padded) / 4));
    x_put16(client, request + 4, (uint16_t)length);
    memcpy(request + 8, name, length);
    x_send(client, request, 8 + padded);
    size_t total = 0;
    uint8_t *reply = x_reply(client, &total);
    int present = reply[8] != 0;
    if (major != NULL) {
        *major = reply[9];
    }
    free(reply);
    return present;
}

int x_list_extensions(xconn *client, char *names, size_t capacity)
{
    uint8_t request[4] = {99, 0, 1, 0};
    x_send(client, request, sizeof(request));
    size_t total = 0;
    uint8_t *reply = x_reply(client, &total);
    size_t count = reply[1];
    size_t used = 0;
    size_t offset = 32;
    for (size_t index = 0; index < count; index++) {
        size_t length = reply[offset];
        offset += 1;
        if (used + length + 1 > capacity) {
            free(reply);
            x_fail("extension name list overflow");
        }
        memcpy(names + used, reply + offset, length);
        used += length;
        names[used++] = '\0';
        offset += length;
    }
    free(reply);
    return (int)count;
}

uint32_t x_get_input_focus(xconn *client)
{
    uint8_t request[4] = {43, 0, 1, 0};
    x_send(client, request, sizeof(request));
    size_t total = 0;
    uint8_t *reply = x_reply(client, &total);
    uint32_t focus = x_get32(client, reply + 8);
    free(reply);
    return focus;
}

void x_create_window(xconn *client, uint32_t wid, uint32_t parent, int depth,
                     int x, int y, unsigned width, unsigned height,
                     uint32_t event_mask)
{
    uint8_t request[36];
    memset(request, 0, sizeof(request));
    request[0] = 1;
    request[1] = (uint8_t)depth;
    x_put16(client, request + 2, 9);
    x_put32(client, request + 4, wid);
    x_put32(client, request + 8, parent);
    x_put16(client, request + 12, (uint16_t)x);
    x_put16(client, request + 14, (uint16_t)y);
    x_put16(client, request + 16, (uint16_t)width);
    x_put16(client, request + 18, (uint16_t)height);
    x_put16(client, request + 20, 0);
    x_put16(client, request + 22, 1);
    x_put32(client, request + 24, 0);
    x_put32(client, request + 28, X_CW_EVENT_MASK);
    x_put32(client, request + 32, event_mask);
    x_send(client, request, sizeof(request));
}

void x_create_window_with_colormap(xconn *client, uint32_t wid, uint32_t parent,
                                   int depth, int x, int y, unsigned width,
                                   unsigned height, uint32_t visual,
                                   uint32_t colormap)
{
    uint8_t request[36];
    memset(request, 0, sizeof(request));
    request[0] = 1;
    request[1] = (uint8_t)depth;
    x_put16(client, request + 2, 9);
    x_put32(client, request + 4, wid);
    x_put32(client, request + 8, parent);
    x_put16(client, request + 12, (uint16_t)x);
    x_put16(client, request + 14, (uint16_t)y);
    x_put16(client, request + 16, (uint16_t)width);
    x_put16(client, request + 18, (uint16_t)height);
    x_put16(client, request + 20, 0);
    x_put16(client, request + 22, 1); /* InputOutput */
    x_put32(client, request + 24, visual);
    x_put32(client, request + 28, 1u << 13); /* CWColormap */
    x_put32(client, request + 32, colormap);
    x_send(client, request, sizeof(request));
}

void x_create_colormap(xconn *client, uint32_t mid, uint32_t window,
                       uint32_t visual)
{
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = 78;
    request[1] = 0; /* AllocNone */
    x_put16(client, request + 2, 4);
    x_put32(client, request + 4, mid);
    x_put32(client, request + 8, window);
    x_put32(client, request + 12, visual);
    x_send(client, request, sizeof(request));
}

void x_map_window(xconn *client, uint32_t wid)
{
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = 8;
    x_put16(client, request + 2, 2);
    x_put32(client, request + 4, wid);
    x_send(client, request, sizeof(request));
}

void x_create_gc(xconn *client, uint32_t gc, uint32_t drawable, uint32_t foreground)
{
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = 55;
    x_put16(client, request + 2, 5);
    x_put32(client, request + 4, gc);
    x_put32(client, request + 8, drawable);
    x_put32(client, request + 12, 1u << 2);
    x_put32(client, request + 16, foreground);
    x_send(client, request, sizeof(request));
}

void x_poly_fill_rectangle(xconn *client, uint32_t drawable, uint32_t gc,
                           int x, int y, unsigned width, unsigned height)
{
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = 70;
    x_put16(client, request + 2, 5);
    x_put32(client, request + 4, drawable);
    x_put32(client, request + 8, gc);
    x_put16(client, request + 12, (uint16_t)x);
    x_put16(client, request + 14, (uint16_t)y);
    x_put16(client, request + 16, (uint16_t)width);
    x_put16(client, request + 18, (uint16_t)height);
    x_send(client, request, sizeof(request));
}

void x_change_event_mask(xconn *client, uint32_t window, uint32_t event_mask)
{
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = 2;
    x_put16(client, request + 2, 4);
    x_put32(client, request + 4, window);
    x_put32(client, request + 8, X_CW_EVENT_MASK);
    x_put32(client, request + 12, event_mask);
    x_send(client, request, sizeof(request));
}

uint32_t x_all_event_masks(xconn *client, uint32_t window)
{
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = 3;
    x_put16(client, request + 2, 2);
    x_put32(client, request + 4, window);
    x_send(client, request, sizeof(request));
    size_t total = 0;
    uint8_t *reply = x_reply(client, &total);
    uint32_t masks = x_get32(client, reply + 32);
    free(reply);
    return masks;
}

void x_set_selection_owner(xconn *client, uint32_t owner, uint32_t selection)
{
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = 22;
    x_put16(client, request + 2, 4);
    x_put32(client, request + 4, owner);
    x_put32(client, request + 8, selection);
    x_put32(client, request + 12, 0);
    x_send(client, request, sizeof(request));
}

uint32_t x_get_selection_owner(xconn *client, uint32_t selection)
{
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = 23;
    x_put16(client, request + 2, 2);
    x_put32(client, request + 4, selection);
    x_send(client, request, sizeof(request));
    size_t total = 0;
    uint8_t *reply = x_reply(client, &total);
    uint32_t owner = x_get32(client, reply + 8);
    free(reply);
    return owner;
}

void x_change_property32(xconn *client, uint32_t window, uint32_t property,
                         uint32_t type, uint32_t value)
{
    uint8_t request[28];
    memset(request, 0, sizeof(request));
    request[0] = 18;
    request[1] = 0;
    x_put16(client, request + 2, 7);
    x_put32(client, request + 4, window);
    x_put32(client, request + 8, property);
    x_put32(client, request + 12, type);
    request[16] = 32;
    x_put32(client, request + 20, 1);
    x_put32(client, request + 24, value);
    x_send(client, request, sizeof(request));
}

void x_change_property32_empty(xconn *client, uint32_t window,
                               uint32_t property, uint32_t type)
{
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = 18;
    request[1] = 0;
    x_put16(client, request + 2, 6);
    x_put32(client, request + 4, window);
    x_put32(client, request + 8, property);
    x_put32(client, request + 12, type);
    request[16] = 32;
    x_put32(client, request + 20, 0);
    x_send(client, request, sizeof(request));
}

void x_get_property(xconn *client, uint32_t window, uint32_t property,
                    xproperty *out)
{
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = 20;
    request[1] = 0;
    x_put16(client, request + 2, 6);
    x_put32(client, request + 4, window);
    x_put32(client, request + 8, property);
    x_put32(client, request + 12, 0);
    x_put32(client, request + 16, 0);
    x_put32(client, request + 20, 1);
    x_send(client, request, sizeof(request));
    size_t total = 0;
    uint8_t *reply = x_reply(client, &total);
    memset(out, 0, sizeof(*out));
    out->format = reply[1];
    out->type = x_get32(client, reply + 8);
    out->bytes_after = x_get32(client, reply + 12);
    out->items = x_get32(client, reply + 16);
    /* Absent: type=None(0) and format=0. A present zero-item property keeps
     * its real type and format, so item count alone cannot mean absence. */
    out->present = out->type != 0;
    if (out->present && out->format == 32 && out->items >= 1) {
        out->value = x_get32(client, reply + 32);
    }
    free(reply);
}

void x_delete_property(xconn *client, uint32_t window, uint32_t property)
{
    uint8_t request[12];
    memset(request, 0, sizeof(request));
    request[0] = 19;
    x_put16(client, request + 2, 3);
    x_put32(client, request + 4, window);
    x_put32(client, request + 8, property);
    x_send(client, request, sizeof(request));
}

int x_big_requests_enable(xconn *client, uint8_t major_opcode)
{
    uint8_t request[4] = {major_opcode, 0, 1, 0};
    x_send(client, request, sizeof(request));
    /* Enable answers with the negotiated request cap in units. */
    size_t total = 0;
    uint8_t *reply = x_reply(client, &total);
    uint32_t max_units = x_get32(client, reply + 8);
    free(reply);
    return max_units >= 1;
}
