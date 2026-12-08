/*
 * Host-side X11 connection (C-166, C-167).
 *
 * See host-x11.h for the contract.  This file speaks the core setup handshake
 * and the request/reply plumbing the host's own clients share; it imports no
 * Xlib, XCB, wlroots or Wayland header.
 */
#define _POSIX_C_SOURCE 200809L

#include "host-x11.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define OP_INTERN_ATOM 16

#define AUTH_NAME "MIT-MAGIC-COOKIE-1"

/* A pathological server would stall the host forever; the pump keeps running
 * the library loop while this budget drains. */
#define PUMP_ATTEMPTS 300
#define PUMP_POLL_MS 25

/* Largest non-setup message this connection accepts. */
#define MESSAGE_LIMIT 4096u

struct host_x11 {
    int fd;
    host_x11_pump_fn pump;
    void *pump_context;
    uint32_t root;
    uint32_t id_base;
    uint32_t id_mask;
    uint16_t sequence;
    /* First error code the server reported for our requests, 0 when none. */
    uint8_t last_error;
    /* Set once the stream is unusable; later calls become no-ops. */
    bool broken;
};

/* ------------------------------------------------------------ I/O plumbing */

void host_x11_pump(struct host_x11 *x11) {
    if (x11 != NULL && x11->pump != NULL) {
        x11->pump(x11->pump_context);
    }
}

/* Read exactly `want` bytes, running the library loop between poll attempts:
 * the server only produces our reply while the host dispatches on its behalf. */
static bool read_full(struct host_x11 *x11, uint8_t *buffer, size_t want) {
    size_t have = 0;
    int stalls = 0;
    while (have < want) {
        ssize_t got = read(x11->fd, buffer + have, want - have);
        if (got > 0) {
            have += (size_t)got;
            stalls = 0;
            continue;
        }
        if (got == 0) {
            x11->broken = true;
            return false;
        }
        if (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
            x11->broken = true;
            return false;
        }
        host_x11_pump(x11);
        struct pollfd poller = {.fd = x11->fd, .events = POLLIN};
        int ready = poll(&poller, 1, PUMP_POLL_MS);
        if (ready < 0 && errno != EINTR) {
            x11->broken = true;
            return false;
        }
        if (ready == 0 && ++stalls > PUMP_ATTEMPTS) {
            x11->broken = true;
            return false;
        }
    }
    return true;
}

static bool write_full(struct host_x11 *x11, const uint8_t *bytes, size_t length) {
    size_t sent = 0;
    int stalls = 0;
    while (sent < length) {
        ssize_t wrote = write(x11->fd, bytes + sent, length - sent);
        if (wrote > 0) {
            sent += (size_t)wrote;
            stalls = 0;
            continue;
        }
        if (wrote < 0 && errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
            x11->broken = true;
            return false;
        }
        struct pollfd poller = {.fd = x11->fd, .events = POLLOUT};
        int ready = poll(&poller, 1, PUMP_POLL_MS);
        if (ready < 0 && errno != EINTR) {
            x11->broken = true;
            return false;
        }
        if (ready == 0 && ++stalls > PUMP_ATTEMPTS) {
            x11->broken = true;
            return false;
        }
    }
    return true;
}

uint16_t host_x11_send(struct host_x11 *x11, const uint8_t *request,
                       size_t length) {
    if (x11 == NULL || x11->broken) {
        return 0;
    }
    uint16_t sequence = x11->sequence;
    if (!write_full(x11, request, length)) {
        return 0;
    }
    x11->sequence = (uint16_t)(x11->sequence + 1u);
    return sequence;
}

bool host_x11_await_reply(struct host_x11 *x11, uint16_t sequence, uint8_t *reply,
                          size_t reply_capacity, size_t *reply_length) {
    if (x11 == NULL || x11->broken) {
        return false;
    }
    for (;;) {
        uint8_t header[32];
        if (!read_full(x11, header, sizeof(header))) {
            return false;
        }
        uint8_t kind = (uint8_t)(header[0] & 0x7fu);
        size_t extra = 0;
        if (kind == 1) {
            extra = (size_t)host_x11_get32(header + 4) * 4u;
        } else if (kind != 0 && (header[0] & 0x80u) != 0) {
            extra = (size_t)host_x11_get32(header + 4) * 4u;
        }
        if (32u + extra > MESSAGE_LIMIT) {
            x11->broken = true;
            return false;
        }
        uint8_t message[MESSAGE_LIMIT];
        memcpy(message, header, sizeof(header));
        if (extra > 0 && !read_full(x11, message + 32, extra)) {
            return false;
        }
        if (kind == 0) {
            /* code, sequence, resource, minor opcode, major opcode */
            if (x11->last_error == 0) {
                x11->last_error = message[1];
            }
            return false;
        }
        if (kind != 1) {
            continue;
        }
        if (host_x11_get16(message + 2) != sequence) {
            continue;
        }
        size_t total = 32u + extra;
        if (total > reply_capacity) {
            x11->broken = true;
            return false;
        }
        memcpy(reply, message, total);
        if (reply_length != NULL) {
            *reply_length = total;
        }
        return true;
    }
}

uint8_t host_x11_take_error(struct host_x11 *x11) {
    if (x11 == NULL) {
        return 0;
    }
    uint8_t error = x11->last_error;
    x11->last_error = 0;
    return error;
}

/* ------------------------------------------------------------- setup */

static bool handle_setup(struct host_x11 *x11, const uint8_t *cookie,
                         size_t cookie_len) {
    static const char auth_name[] = AUTH_NAME;
    size_t name_length = sizeof(auth_name) - 1u;
    size_t name_padded = (name_length + 3u) & ~(size_t)3u;
    size_t data_padded = (cookie_len + 3u) & ~(size_t)3u;
    size_t total = 12u + name_padded + data_padded;
    uint8_t *request = calloc(1, total);
    if (request == NULL) {
        return false;
    }
    request[0] = 'l'; /* little endian: the byte order every reply is read in */
    host_x11_put16(request + 2, 11);
    host_x11_put16(request + 4, 0);
    host_x11_put16(request + 6, (uint16_t)name_length);
    host_x11_put16(request + 8, (uint16_t)cookie_len);
    memcpy(request + 12, auth_name, name_length);
    memcpy(request + 12 + name_padded, cookie, cookie_len);
    bool written = write_full(x11, request, total);
    free(request);
    if (!written) {
        return false;
    }

    uint8_t header[8];
    if (!read_full(x11, header, sizeof(header))) {
        return false;
    }
    size_t rest = (size_t)host_x11_get16(header + 6) * 4u;
    if (rest < 32u || rest > 65536u) {
        return false;
    }
    uint8_t *message = calloc(1, 8u + rest);
    if (message == NULL) {
        return false;
    }
    memcpy(message, header, sizeof(header));
    bool ok = read_full(x11, message + 8, rest) && message[0] == 1;
    if (ok) {
        x11->id_base = host_x11_get32(message + 12);
        x11->id_mask = host_x11_get32(message + 16);
        uint16_t vendor_length = host_x11_get16(message + 24);
        size_t vendor_padded = ((size_t)vendor_length + 3u) & ~(size_t)3u;
        size_t formats = message[29];
        size_t screen_start = 40u + vendor_padded + formats * 8u;
        ok = 8u + rest >= screen_start + 40u;
        if (ok) {
            x11->root = host_x11_get32(message + screen_start);
            x11->sequence = 1; /* the first request after the setup handshake */
        }
    }
    free(message);
    return ok;
}

uint32_t host_x11_intern_atom(struct host_x11 *x11, const char *name) {
    if (x11 == NULL || x11->broken || name == NULL) {
        return 0;
    }
    size_t length = strlen(name);
    size_t padded = (length + 3u) & ~(size_t)3u;
    size_t total = 8u + padded;
    uint8_t request[128];
    if (total > sizeof(request)) {
        return 0;
    }
    memset(request, 0, sizeof(request));
    request[0] = OP_INTERN_ATOM;
    request[1] = 0; /* create when absent: the names are ours to introduce */
    host_x11_put16(request + 2, (uint16_t)(total / 4u));
    host_x11_put16(request + 4, (uint16_t)length);
    memcpy(request + 8, name, length);
    uint16_t sequence = host_x11_send(x11, request, total);
    if (sequence == 0) {
        return 0;
    }
    uint8_t reply[64];
    if (!host_x11_await_reply(x11, sequence, reply, sizeof(reply), NULL)) {
        return 0;
    }
    return host_x11_get32(reply + 8);
}

/* ----------------------------------------------------------- accessors */

bool host_x11_is_broken(const struct host_x11 *x11) {
    return x11 == NULL || x11->broken;
}

uint32_t host_x11_root(const struct host_x11 *x11) {
    return x11 != NULL ? x11->root : 0;
}

uint32_t host_x11_new_id(const struct host_x11 *x11, uint32_t index) {
    if (x11 == NULL) {
        return 0;
    }
    return x11->id_base | (index & x11->id_mask);
}

/* --------------------------------------------------------------- lifecycle */

struct host_x11 *host_x11_open(int fd, const uint8_t *cookie, size_t cookie_len,
                               host_x11_pump_fn pump, void *pump_context) {
    if (fd < 0 || cookie == NULL || cookie_len == 0) {
        if (fd >= 0) {
            close(fd);
        }
        return NULL;
    }
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0) {
        close(fd);
        return NULL;
    }
    struct host_x11 *x11 = calloc(1, sizeof(*x11));
    if (x11 == NULL) {
        close(fd);
        return NULL;
    }
    x11->fd = fd;
    x11->pump = pump;
    x11->pump_context = pump_context;
    if (!handle_setup(x11, cookie, cookie_len)) {
        close(fd);
        free(x11);
        return NULL;
    }
    x11->last_error = 0;
    return x11;
}

void host_x11_close(struct host_x11 *x11) {
    if (x11 == NULL) {
        return;
    }
    if (x11->fd >= 0) {
        close(x11->fd);
    }
    free(x11);
}
