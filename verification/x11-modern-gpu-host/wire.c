#include "wire.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

void wire_fail(const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL: ");
    vfprintf(stderr, format, args);
    fprintf(stderr, "\n");
    va_end(args);
    exit(1);
}

uint16_t wire_get16(const wire_client *client, const uint8_t *bytes)
{
    return client->big_endian ? (uint16_t)((bytes[0] << 8) | bytes[1])
                              : (uint16_t)((bytes[1] << 8) | bytes[0]);
}

uint32_t wire_get32(const wire_client *client, const uint8_t *bytes)
{
    if (client->big_endian) {
        return ((uint32_t)bytes[0] << 24) | ((uint32_t)bytes[1] << 16) |
               ((uint32_t)bytes[2] << 8) | bytes[3];
    }
    return ((uint32_t)bytes[3] << 24) | ((uint32_t)bytes[2] << 16) |
           ((uint32_t)bytes[1] << 8) | bytes[0];
}

void wire_put16(const wire_client *client, uint8_t *bytes, uint16_t value)
{
    if (client->big_endian) {
        bytes[0] = (uint8_t)(value >> 8);
        bytes[1] = (uint8_t)value;
    } else {
        bytes[1] = (uint8_t)(value >> 8);
        bytes[0] = (uint8_t)value;
    }
}

void wire_put32(const wire_client *client, uint8_t *bytes, uint32_t value)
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

int wire_socketpair(int *client_fd)
{
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair) != 0) {
        wire_fail("socketpair: %s", strerror(errno));
    }
    signal(SIGPIPE, SIG_IGN);
    fcntl(pair[1], F_SETFL, fcntl(pair[1], F_GETFL) | O_NONBLOCK);
    *client_fd = pair[1];
    return pair[0];
}

void wire_init(wire_client *client, int fd, wire_pump_fn pump, void *pump_user,
               wire_event_fn event_cb, void *event_user)
{
    memset(client, 0, sizeof(*client));
    client->fd = fd;
    client->pump = pump;
    client->pump_user = pump_user;
    client->event_cb = event_cb;
    client->event_user = event_user;
    client->depth32_visual.present = 0;
}

static void pump(wire_client *client)
{
    if (client->pump != NULL) {
        client->pump(client->pump_user);
    }
}

static int recv_once(wire_client *client, void *buffer, size_t count)
{
    struct iovec iov;
    iov.iov_base = buffer;
    iov.iov_len = count;
    char control[CMSG_SPACE(sizeof(int) * 8)];
    memset(control, 0, sizeof(control));
    struct msghdr message;
    memset(&message, 0, sizeof(message));
    message.msg_iov = &iov;
    message.msg_iovlen = 1;
    message.msg_control = control;
    message.msg_controllen = sizeof(control);
    ssize_t got;
    do {
        got = recvmsg(client->fd, &message, 0);
    } while (got < 0 && errno == EINTR);
    if (got < 0) {
        return -1;
    }
    for (struct cmsghdr *header = CMSG_FIRSTHDR(&message); header != NULL;
         header = CMSG_NXTHDR(&message, header)) {
        if (header->cmsg_level != SOL_SOCKET || header->cmsg_type != SCM_RIGHTS) {
            continue;
        }
        int count_fds = (int)((header->cmsg_len - CMSG_LEN(0)) / sizeof(int));
        int *values = (int *)CMSG_DATA(header);
        for (int index = 0; index < count_fds; index++) {
            if (client->pending_fd_count < 16) {
                client->pending_fds[client->pending_fd_count++] = values[index];
            } else {
                close(values[index]);
            }
        }
    }
    return (int)got;
}

static void read_exact(wire_client *client, void *buffer, size_t count)
{
    size_t filled = 0;
    while (filled < count) {
        pump(client);
        struct pollfd descriptor;
        descriptor.fd = client->fd;
        descriptor.events = POLLIN;
        descriptor.revents = 0;
        int ready = poll(&descriptor, 1, 20);
        if (ready <= 0) {
            continue;
        }
        int got = recv_once(client, (uint8_t *)buffer + filled, count - filled);
        if (got < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            continue;
        }
        if (got <= 0) {
            wire_fail("client read failed: %s", got == 0 ? "closed" : strerror(errno));
        }
        filled += (size_t)got;
    }
}

static void write_exact(wire_client *client, const void *buffer, size_t count,
                        int attached_fd)
{
    size_t written = 0;
    while (written < count) {
        struct iovec iov;
        iov.iov_base = (void *)((const uint8_t *)buffer + written);
        iov.iov_len = count - written;
        char control[CMSG_SPACE(sizeof(int))];
        memset(control, 0, sizeof(control));
        struct msghdr message;
        memset(&message, 0, sizeof(message));
        message.msg_iov = &iov;
        message.msg_iovlen = 1;
        if (attached_fd >= 0) {
            message.msg_control = control;
            message.msg_controllen = sizeof(control);
            struct cmsghdr *header = CMSG_FIRSTHDR(&message);
            header->cmsg_level = SOL_SOCKET;
            header->cmsg_type = SCM_RIGHTS;
            header->cmsg_len = CMSG_LEN(sizeof(int));
            memcpy(CMSG_DATA(header), &attached_fd, sizeof(int));
        }
        ssize_t wrote;
        do {
            wrote = sendmsg(client->fd, &message, 0);
        } while (wrote < 0 && errno == EINTR);
        if (wrote < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            pump(client);
            continue;
        }
        if (wrote <= 0) {
            wire_fail("client write failed: %s", strerror(errno));
        }
        written += (size_t)wrote;
        attached_fd = -1;
    }
}

int wire_setup(wire_client *client, const uint8_t *name, size_t name_len,
               const uint8_t *data, size_t data_len)
{
    uint8_t setup[1024];
    memset(setup, 0, sizeof(setup));
    size_t size = 12;
    setup[0] = client->big_endian ? 'B' : 'l';
    setup[1] = 0;
    wire_put16(client, setup + 2, 11);
    wire_put16(client, setup + 4, 0);
    wire_put16(client, setup + 6, (uint16_t)name_len);
    wire_put16(client, setup + 8, (uint16_t)data_len);
    wire_put16(client, setup + 10, 0);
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
    pump(client);
    write_exact(client, setup, size, -1);

    uint8_t head[8];
    read_exact(client, head, sizeof(head));
    uint16_t units = wire_get16(client, head + 6);
    uint8_t *body = calloc(1, (size_t)units * 4 + 1);
    if (body == NULL) {
        wire_fail("setup body allocation");
    }
    read_exact(client, body, (size_t)units * 4);
    if (head[0] != 1) {
        free(body);
        return head[0];
    }
    size_t packet_len = 8 + (size_t)units * 4;
    uint8_t *packet = calloc(1, packet_len + 1);
    if (packet == NULL) {
        wire_fail("setup packet allocation");
    }
    memcpy(packet, head, 8);
    memcpy(packet + 8, body, (size_t)units * 4);
    free(body);
    if (packet_len < 40) {
        wire_fail("Setup fixed header is truncated");
    }
    client->base = wire_get32(client, packet + 12);
    client->mask = wire_get32(client, packet + 16);
    uint16_t vendor_len = wire_get16(client, packet + 24);
    uint8_t format_count = packet[29];
    size_t vendor_start = 40;
    size_t formats_start = vendor_start + ((vendor_len + 3) & ~3u);
    size_t screens_start = formats_start + (size_t)format_count * 8;
    if (screens_start + 40 > packet_len) {
        wire_fail("Setup screen record is truncated");
    }
    client->root = wire_get32(client, packet + screens_start);
    client->width = wire_get16(client, packet + screens_start + 20);
    client->height = wire_get16(client, packet + screens_start + 22);
    size_t depth_count = packet[screens_start + 39];
    size_t offset = screens_start + 40;
    for (size_t index = 0; index < depth_count; index++) {
        if (offset + 8 > packet_len) {
            wire_fail("Setup depth list is truncated");
        }
        uint8_t depth = packet[offset];
        uint16_t visual_count = wire_get16(client, packet + offset + 2);
        size_t cursor = offset + 8;
        for (size_t visual_index = 0; visual_index < visual_count; visual_index++) {
            if (cursor + 24 > packet_len) {
                wire_fail("Setup visual list is truncated");
            }
            if (depth == 32 && !client->depth32_visual.present) {
                wire_visual *visual = &client->depth32_visual;
                visual->present = 1;
                visual->id = wire_get32(client, packet + cursor);
                visual->visual_class = packet[cursor + 4];
                visual->bits_per_rgb = packet[cursor + 5];
                visual->entries = wire_get16(client, packet + cursor + 6);
                visual->red_mask = wire_get32(client, packet + cursor + 8);
                visual->green_mask = wire_get32(client, packet + cursor + 12);
                visual->blue_mask = wire_get32(client, packet + cursor + 16);
                visual->alpha_mask = wire_get32(client, packet + cursor + 20);
            }
            cursor += 24;
        }
        offset = cursor;
    }
    free(packet);
    return 1;
}

void wire_send(wire_client *client, const uint8_t *bytes, size_t count)
{
    pump(client);
    write_exact(client, bytes, count, -1);
}

void wire_send_with_fd(wire_client *client, const uint8_t *bytes, size_t count,
                       int attached_fd)
{
    pump(client);
    write_exact(client, bytes, count, attached_fd);
}

static int read_packet(wire_client *client, uint8_t *packet, size_t capacity,
                       size_t *length)
{
    read_exact(client, packet, 32);
    uint32_t units = 0;
    if (packet[0] == 1 || packet[0] == 35) {
        units = wire_get32(client, packet + 4);
    }
    size_t total = 32 + (size_t)units * 4;
    if (total > capacity) {
        wire_fail("X11 packet %zu bytes exceeds %zu-byte buffer", total, capacity);
    }
    if (units > 0) {
        read_exact(client, packet + 32, (size_t)units * 4);
    }
    *length = total;
    return packet[0];
}

uint8_t *wire_wait_reply(wire_client *client, size_t *total, int *error_out)
{
    uint8_t packet[1024];
    for (;;) {
        size_t length = 0;
        int type = read_packet(client, packet, sizeof(packet), &length);
        if (type == 1) {
            uint8_t *reply = calloc(1, length + 1);
            if (reply == NULL) {
                wire_fail("reply allocation");
            }
            memcpy(reply, packet, length);
            if (total != NULL) {
                *total = length;
            }
            if (error_out != NULL) {
                *error_out = client->pending_error;
                client->pending_error = 0;
            }
            return reply;
        }
        if (type == 0) {
            uint8_t *reply = calloc(1, length + 1);
            if (reply == NULL) {
                wire_fail("error allocation");
            }
            memcpy(reply, packet, length);
            if (total != NULL) {
                *total = length;
            }
            if (error_out != NULL) {
                *error_out = packet[1];
            } else {
                client->pending_error = packet[1];
            }
            return reply;
        }
        if (type == 35 && client->event_cb != NULL) {
            client->event_cb(client->event_user, packet, length);
        }
    }
}

int wire_roundtrip(wire_client *client)
{
    uint8_t request[4] = {43, 0, 1, 0};
    wire_send(client, request, sizeof(request));
    int error = 0;
    size_t total = 0;
    uint8_t *reply = wire_wait_reply(client, &total, &error);
    free(reply);
    return error;
}

int wire_consume_packet(wire_client *client)
{
    struct pollfd descriptor;
    descriptor.fd = client->fd;
    descriptor.events = POLLIN;
    descriptor.revents = 0;
    if (poll(&descriptor, 1, 0) <= 0) {
        return 0;
    }
    uint8_t packet[1024];
    size_t length = 0;
    int type = read_packet(client, packet, sizeof(packet), &length);
    if (type == 0) {
        client->pending_error = packet[1];
        return 1;
    }
    if (type == 35 && client->event_cb != NULL) {
        client->event_cb(client->event_user, packet, length);
    }
    return 1;
}

uint32_t wire_intern(wire_client *client, const char *name)
{
    size_t length = strlen(name);
    size_t padded = (length + 3) & ~(size_t)3;
    uint8_t request[8 + 256];
    memset(request, 0, sizeof(request));
    request[0] = 16;
    wire_put16(client, request + 2, (uint16_t)((8 + padded) / 4));
    wire_put16(client, request + 4, (uint16_t)length);
    memcpy(request + 8, name, length);
    wire_send(client, request, 8 + padded);
    size_t total = 0;
    int error = 0;
    uint8_t *reply = wire_wait_reply(client, &total, &error);
    if (error != 0) {
        wire_fail("InternAtom(%s) X error %d", name, error);
    }
    uint32_t atom = wire_get32(client, reply + 8);
    free(reply);
    return atom;
}

int wire_query_extension(wire_client *client, const char *name, uint8_t *major)
{
    size_t length = strlen(name);
    size_t padded = (length + 3) & ~(size_t)3;
    uint8_t request[8 + 256];
    memset(request, 0, sizeof(request));
    request[0] = 98;
    wire_put16(client, request + 2, (uint16_t)((8 + padded) / 4));
    wire_put16(client, request + 4, (uint16_t)length);
    memcpy(request + 8, name, length);
    wire_send(client, request, 8 + padded);
    size_t total = 0;
    int error = 0;
    uint8_t *reply = wire_wait_reply(client, &total, &error);
    if (error != 0) {
        wire_fail("QueryExtension(%s) X error %d", name, error);
    }
    int present = reply[8] != 0;
    if (major != NULL) {
        *major = reply[9];
    }
    free(reply);
    return present;
}

int wire_list_extensions(wire_client *client, char *names, size_t capacity)
{
    uint8_t request[4] = {99, 0, 1, 0};
    wire_send(client, request, sizeof(request));
    size_t total = 0;
    int error = 0;
    uint8_t *reply = wire_wait_reply(client, &total, &error);
    if (error != 0) {
        wire_fail("ListExtensions X error %d", error);
    }
    size_t count = reply[1];
    size_t used = 0;
    size_t offset = 32;
    for (size_t index = 0; index < count; index++) {
        size_t length = reply[offset];
        offset += 1;
        if (used + length + 1 > capacity) {
            free(reply);
            wire_fail("extension name list overflow");
        }
        memcpy(names + used, reply + offset, length);
        used += length;
        names[used++] = '\0';
        offset += length;
    }
    free(reply);
    return (int)count;
}

int wire_query_version(wire_client *client, uint8_t major, uint32_t wanted_major,
                       uint32_t wanted_minor, uint32_t *out_major, uint32_t *out_minor)
{
    uint8_t request[12];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = 0;
    wire_put16(client, request + 2, 3);
    wire_put32(client, request + 4, wanted_major);
    wire_put32(client, request + 8, wanted_minor);
    wire_send(client, request, sizeof(request));
    size_t total = 0;
    int error = 0;
    uint8_t *reply = wire_wait_reply(client, &total, &error);
    if (error != 0) {
        wire_fail("QueryVersion(major=%u) X error %d", major, error);
    }
    if (out_major != NULL) {
        *out_major = wire_get32(client, reply + 8);
    }
    if (out_minor != NULL) {
        *out_minor = wire_get32(client, reply + 12);
    }
    free(reply);
    return 0;
}

int wire_sync_initialize(wire_client *client, uint8_t major, uint8_t wanted_major,
                         uint8_t wanted_minor, uint8_t *out_major, uint8_t *out_minor)
{
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = 0;
    wire_put16(client, request + 2, 2);
    request[4] = wanted_major;
    request[5] = wanted_minor;
    wire_send(client, request, sizeof(request));
    size_t total = 0;
    int error = 0;
    uint8_t *reply = wire_wait_reply(client, &total, &error);
    if (error != 0) {
        free(reply);
        wire_fail("SYNC.Initialize X error %d", error);
    }
    if (out_major != NULL) {
        *out_major = reply[8];
    }
    if (out_minor != NULL) {
        *out_minor = reply[9];
    }
    free(reply);
    return 0;
}

uint32_t wire_get_input_focus(wire_client *client)
{
    uint8_t request[4] = {43, 0, 1, 0};
    wire_send(client, request, sizeof(request));
    size_t total = 0;
    int error = 0;
    uint8_t *reply = wire_wait_reply(client, &total, &error);
    if (error != 0) {
        wire_fail("GetInputFocus X error %d", error);
    }
    uint32_t focus = wire_get32(client, reply + 8);
    free(reply);
    return focus;
}

void wire_create_window(wire_client *client, uint32_t wid, uint32_t parent, int depth,
                        int x, int y, unsigned width, unsigned height,
                        uint32_t event_mask)
{
    uint8_t request[36];
    memset(request, 0, sizeof(request));
    request[0] = 1;
    request[1] = (uint8_t)depth;
    wire_put16(client, request + 2, 9);
    wire_put32(client, request + 4, wid);
    wire_put32(client, request + 8, parent);
    wire_put16(client, request + 12, (uint16_t)x);
    wire_put16(client, request + 14, (uint16_t)y);
    wire_put16(client, request + 16, (uint16_t)width);
    wire_put16(client, request + 18, (uint16_t)height);
    wire_put16(client, request + 20, 0);
    wire_put16(client, request + 22, 1);
    wire_put32(client, request + 24, 0);
    wire_put32(client, request + 28, 1u << 11);
    wire_put32(client, request + 32, event_mask);
    wire_send(client, request, sizeof(request));
}

void wire_create_window_with_colormap(wire_client *client, uint32_t wid, uint32_t parent,
                                      int depth, int x, int y, unsigned width,
                                      unsigned height, uint32_t visual,
                                      uint32_t colormap)
{
    uint8_t request[36];
    memset(request, 0, sizeof(request));
    request[0] = 1;
    request[1] = (uint8_t)depth;
    wire_put16(client, request + 2, 9);
    wire_put32(client, request + 4, wid);
    wire_put32(client, request + 8, parent);
    wire_put16(client, request + 12, (uint16_t)x);
    wire_put16(client, request + 14, (uint16_t)y);
    wire_put16(client, request + 16, (uint16_t)width);
    wire_put16(client, request + 18, (uint16_t)height);
    wire_put16(client, request + 20, 0);
    wire_put16(client, request + 22, 1);
    wire_put32(client, request + 24, visual);
    wire_put32(client, request + 28, 1u << 13);
    wire_put32(client, request + 32, colormap);
    wire_send(client, request, sizeof(request));
}

void wire_create_colormap(wire_client *client, uint32_t mid, uint32_t window,
                          uint32_t visual)
{
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = 78;
    request[1] = 0;
    wire_put16(client, request + 2, 4);
    wire_put32(client, request + 4, mid);
    wire_put32(client, request + 8, window);
    wire_put32(client, request + 12, visual);
    wire_send(client, request, sizeof(request));
}

void wire_map_window(wire_client *client, uint32_t wid)
{
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = 8;
    wire_put16(client, request + 2, 2);
    wire_put32(client, request + 4, wid);
    wire_send(client, request, sizeof(request));
}

void wire_unmap_window(wire_client *client, uint32_t wid)
{
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = 10;
    wire_put16(client, request + 2, 2);
    wire_put32(client, request + 4, wid);
    wire_send(client, request, sizeof(request));
}

void wire_destroy_window(wire_client *client, uint32_t wid)
{
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = 4;
    wire_put16(client, request + 2, 2);
    wire_put32(client, request + 4, wid);
    wire_send(client, request, sizeof(request));
}

void wire_configure_size(wire_client *client, uint32_t wid, unsigned width,
                         unsigned height)
{
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = 12;
    wire_put16(client, request + 2, 5);
    wire_put32(client, request + 4, wid);
    wire_put16(client, request + 8, (uint16_t)((1u << 2) | (1u << 3)));
    wire_put32(client, request + 12, width);
    wire_put32(client, request + 16, height);
    wire_send(client, request, sizeof(request));
}

void wire_create_gc(wire_client *client, uint32_t gc, uint32_t drawable,
                    uint32_t foreground)
{
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = 55;
    wire_put16(client, request + 2, 5);
    wire_put32(client, request + 4, gc);
    wire_put32(client, request + 8, drawable);
    wire_put32(client, request + 12, 1u << 2);
    wire_put32(client, request + 16, foreground);
    wire_send(client, request, sizeof(request));
}

void wire_poly_fill_rectangle(wire_client *client, uint32_t drawable, uint32_t gc,
                              int x, int y, unsigned width, unsigned height)
{
    uint8_t request[20];
    memset(request, 0, sizeof(request));
    request[0] = 70;
    wire_put16(client, request + 2, 5);
    wire_put32(client, request + 4, drawable);
    wire_put32(client, request + 8, gc);
    wire_put16(client, request + 12, (uint16_t)x);
    wire_put16(client, request + 14, (uint16_t)y);
    wire_put16(client, request + 16, (uint16_t)width);
    wire_put16(client, request + 18, (uint16_t)height);
    wire_send(client, request, sizeof(request));
}

void wire_free_pixmap(wire_client *client, uint32_t pixmap)
{
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = 54;
    wire_put16(client, request + 2, 2);
    wire_put32(client, request + 4, pixmap);
    wire_send(client, request, sizeof(request));
}

int wire_dri3_open(wire_client *client, uint8_t major, uint32_t drawable,
                   uint32_t provider, int *out_fd, uint32_t *drm_major,
                   uint32_t *drm_minor)
{
    uint8_t request[12];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = 1;
    wire_put16(client, request + 2, 3);
    wire_put32(client, request + 4, drawable);
    wire_put32(client, request + 8, provider);
    wire_send(client, request, sizeof(request));
    size_t total = 0;
    int error = 0;
    uint8_t *reply = wire_wait_reply(client, &total, &error);
    if (error != 0 || reply[1] != 1 || client->pending_fd_count == 0) {
        free(reply);
        return -1;
    }
    if (drm_major != NULL) {
        *drm_major = wire_get32(client, reply + 8);
    }
    if (drm_minor != NULL) {
        *drm_minor = wire_get32(client, reply + 12);
    }
    *out_fd = client->pending_fds[0];
    for (int index = 1; index < client->pending_fd_count; index++) {
        client->pending_fds[index - 1] = client->pending_fds[index];
    }
    client->pending_fd_count--;
    free(reply);
    return 0;
}

void wire_dri3_pixmap_from_buffers(wire_client *client, uint8_t major, uint32_t pixmap,
                                   uint32_t window, uint16_t width, uint16_t height,
                                   uint8_t depth, uint8_t bpp, uint32_t stride,
                                   uint32_t offset, uint64_t modifier, int dmabuf_fd)
{
    uint8_t request[64];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = 7;
    wire_put16(client, request + 2, 16);
    wire_put32(client, request + 4, pixmap);
    wire_put32(client, request + 8, window);
    request[12] = 1;
    wire_put16(client, request + 16, width);
    wire_put16(client, request + 18, height);
    wire_put32(client, request + 20, stride);
    wire_put32(client, request + 24, offset);
    request[52] = depth;
    request[53] = bpp;
    wire_put32(client, request + 56, (uint32_t)(modifier & 0xffffffffu));
    wire_put32(client, request + 60, (uint32_t)(modifier >> 32));
    pump(client);
    write_exact(client, request, sizeof(request), dmabuf_fd);
}

void wire_present_select_input(wire_client *client, uint8_t major, uint32_t eid,
                               uint32_t window, uint32_t mask)
{
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = 3;
    wire_put16(client, request + 2, 4);
    wire_put32(client, request + 4, eid);
    wire_put32(client, request + 8, window);
    wire_put32(client, request + 12, mask);
    wire_send(client, request, sizeof(request));
}

int wire_present_query_capabilities(wire_client *client, uint8_t major, uint32_t target,
                                    uint32_t *capabilities)
{
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = 4;
    wire_put16(client, request + 2, 2);
    wire_put32(client, request + 4, target);
    wire_send(client, request, sizeof(request));
    size_t total = 0;
    int error = 0;
    uint8_t *reply = wire_wait_reply(client, &total, &error);
    if (error != 0) {
        free(reply);
        return -1;
    }
    *capabilities = wire_get32(client, reply + 8);
    free(reply);
    return 0;
}

void wire_present_pixmap(wire_client *client, uint8_t major, uint32_t window,
                         uint32_t pixmap, uint32_t serial, uint32_t valid,
                         uint32_t update, int16_t x_off, int16_t y_off,
                         uint32_t wait_fence, uint32_t idle_fence, uint32_t options,
                         uint64_t target_msc, uint64_t divisor, uint64_t remainder)
{
    uint8_t request[72];
    memset(request, 0, sizeof(request));
    request[0] = major;
    request[1] = 1;
    wire_put16(client, request + 2, 18);
    wire_put32(client, request + 4, window);
    wire_put32(client, request + 8, pixmap);
    wire_put32(client, request + 12, serial);
    wire_put32(client, request + 16, valid);
    wire_put32(client, request + 20, update);
    wire_put16(client, request + 24, (uint16_t)x_off);
    wire_put16(client, request + 26, (uint16_t)y_off);
    wire_put32(client, request + 28, 0);
    wire_put32(client, request + 32, wait_fence);
    wire_put32(client, request + 36, idle_fence);
    wire_put32(client, request + 40, options);
    wire_put32(client, request + 44, 0);
    wire_put32(client, request + 48, (uint32_t)target_msc);
    wire_put32(client, request + 52, (uint32_t)(target_msc >> 32));
    wire_put32(client, request + 56, (uint32_t)divisor);
    wire_put32(client, request + 60, (uint32_t)(divisor >> 32));
    wire_put32(client, request + 64, (uint32_t)remainder);
    wire_put32(client, request + 68, (uint32_t)(remainder >> 32));
    wire_send(client, request, sizeof(request));
}
