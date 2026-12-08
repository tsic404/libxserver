/*
 * Host-side XSettings service (C-166).
 *
 * See host-xsettings.h for the contract.  The payload is the XSETTINGS header
 * with an empty settings list; GTK and Qt reject a shorter property, so "empty"
 * means zero records, not zero bytes.
 */
#define _POSIX_C_SOURCE 200809L

#include "host-xsettings.h"

#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define OP_CREATE_WINDOW 1
#define OP_CHANGE_PROPERTY 18
#define OP_GET_PROPERTY 20
#define OP_SET_SELECTION_OWNER 22
#define OP_GET_SELECTION_OWNER 23

#define SELECTION_NAME "_XSETTINGS_S0"
#define SETTINGS_NAME "_XSETTINGS_SETTINGS"

/* byte-order (LSBFirst) + 3 unused + serial + record count. */
#define SETTINGS_HEADER_BYTES 12u
#define SETTINGS_PROPERTY_BYTES (SETTINGS_HEADER_BYTES / 4u)

#define REPLY_CAPACITY 64u

struct host_xsettings {
    struct host_x11 *x11;
    uint32_t window;
    uint32_t selection;
    uint32_t settings_atom;
};

static const uint8_t EMPTY_SETTINGS[SETTINGS_HEADER_BYTES] = {
    0, 0, 0, 0, /* byte-order, unused */
    0, 0, 0, 0, /* serial */
    0, 0, 0, 0, /* number of settings records */
};

/* CreateWindow, depth and class CopyFromParent, 1x1 and unmapped: the settings
 * window only carries the property and the selection. */
static bool create_settings_window(struct host_xsettings *settings) {
    uint32_t window = host_x11_new_id(settings->x11, 1);
    if (window == 0) {
        return false;
    }
    uint8_t request[32];
    memset(request, 0, sizeof(request));
    request[0] = OP_CREATE_WINDOW;
    request[1] = 0; /* depth: CopyFromParent */
    host_x11_put16(request + 2, 8);
    host_x11_put32(request + 4, window);
    host_x11_put32(request + 8, host_x11_root(settings->x11));
    host_x11_put16(request + 16, 1);
    host_x11_put16(request + 18, 1);
    host_x11_put16(request + 22, 0); /* class: CopyFromParent */
    /* visual, value-mask and value list stay zero. */
    if (host_x11_send(settings->x11, request, sizeof(request)) == 0) {
        return false;
    }
    settings->window = window;
    return true;
}

static bool write_settings_property(struct host_xsettings *settings) {
    uint8_t request[24 + SETTINGS_HEADER_BYTES];
    memset(request, 0, sizeof(request));
    request[0] = OP_CHANGE_PROPERTY;
    request[1] = 0; /* mode: Replace */
    host_x11_put16(request + 2, (uint16_t)(sizeof(request) / 4u));
    host_x11_put32(request + 4, settings->window);
    host_x11_put32(request + 8, settings->settings_atom);
    host_x11_put32(request + 12, settings->settings_atom);
    request[16] = 8; /* format */
    host_x11_put32(request + 20, SETTINGS_HEADER_BYTES);
    memcpy(request + 24, EMPTY_SETTINGS, SETTINGS_HEADER_BYTES);
    return host_x11_send(settings->x11, request, sizeof(request)) != 0;
}

static bool take_selection(struct host_xsettings *settings) {
    uint8_t request[16];
    memset(request, 0, sizeof(request));
    request[0] = OP_SET_SELECTION_OWNER;
    host_x11_put16(request + 2, 4);
    host_x11_put32(request + 4, settings->window);
    host_x11_put32(request + 8, settings->selection);
    host_x11_put32(request + 12, 0); /* CurrentTime: the server clock */
    return host_x11_send(settings->x11, request, sizeof(request)) != 0;
}

/* A send-only request reports failure later; a reply round trip after it
 * proves the server committed the change before the host claims readiness. */
static bool has_selection(struct host_xsettings *settings) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_SELECTION_OWNER;
    host_x11_put16(request + 2, 2);
    host_x11_put32(request + 4, settings->selection);
    uint16_t sequence = host_x11_send(settings->x11, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t reply[REPLY_CAPACITY];
    if (!host_x11_await_reply(settings->x11, sequence, reply, sizeof(reply), NULL)) {
        return false;
    }
    return host_x11_get32(reply + 8) == settings->window;
}

static bool has_settings_property(struct host_xsettings *settings) {
    uint8_t request[24];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_PROPERTY;
    request[1] = 0; /* no deletion */
    host_x11_put16(request + 2, 6);
    host_x11_put32(request + 4, settings->window);
    host_x11_put32(request + 8, settings->settings_atom);
    host_x11_put32(request + 12, settings->settings_atom);
    host_x11_put32(request + 16, 0); /* offset */
    host_x11_put32(request + 20, SETTINGS_HEADER_BYTES);
    uint16_t sequence = host_x11_send(settings->x11, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    uint8_t reply[REPLY_CAPACITY];
    if (!host_x11_await_reply(settings->x11, sequence, reply, sizeof(reply), NULL)) {
        return false;
    }
    if (reply[1] != 8) {
        return false;
    }
    if (host_x11_get32(reply + 8) != settings->settings_atom) {
        return false;
    }
    if (host_x11_get32(reply + 16) != SETTINGS_HEADER_BYTES) {
        return false;
    }
    /* The list really is empty: the record count follows byte-order, unused
     * bytes and the serial. */
    return host_x11_get32(reply + 32 + 8) == 0;
}

/* --------------------------------------------------------------- lifecycle */

struct host_xsettings *host_xsettings_open(int fd, const uint8_t *cookie,
                                           size_t cookie_len,
                                           host_x11_pump_fn pump,
                                           void *pump_context) {
    struct host_x11 *x11 =
        host_x11_open(fd, cookie, cookie_len, pump, pump_context);
    if (x11 == NULL) {
        return NULL;
    }
    struct host_xsettings *settings = calloc(1, sizeof(*settings));
    if (settings == NULL) {
        host_x11_close(x11);
        return NULL;
    }
    settings->x11 = x11;
    settings->selection = host_x11_intern_atom(x11, SELECTION_NAME);
    settings->settings_atom = host_x11_intern_atom(x11, SETTINGS_NAME);
    bool ready = settings->selection != 0 && settings->settings_atom != 0 &&
                 host_x11_root(x11) != 0 && create_settings_window(settings) &&
                 write_settings_property(settings) && take_selection(settings) &&
                 has_selection(settings) && has_settings_property(settings);
    if (!ready || host_x11_is_broken(x11) || host_x11_take_error(x11) != 0) {
        host_x11_close(x11);
        free(settings);
        return NULL;
    }
    return settings;
}

void host_xsettings_close(struct host_xsettings *settings) {
    if (settings == NULL) {
        return;
    }
    host_x11_close(settings->x11);
    free(settings);
}

uint32_t host_xsettings_window(const struct host_xsettings *settings) {
    return settings != NULL ? settings->window : 0;
}
