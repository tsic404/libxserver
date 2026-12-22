/*
 * Host-side X11 connection (C-166, C-167).
 *
 * Both host-owned clients in the example compositor — window operations and
 * the XSettings owner — are authenticated X11 clients of the instance the
 * compositor embeds.  This module owns the connection: the setup handshake,
 * the request/reply round trips and the small byte-order helpers request
 * builders need.  Callers own the protocol requests and their meaning.
 *
 * It never reads XIDs from the library ABI; callers address what they need the
 * way any X11 client does (C-16).
 */
#ifndef XSV_HOST_X11_H
#define XSV_HOST_X11_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct host_x11;

/* The host drives the library loop itself; a blocking request/reply needs a
 * positive-budget dispatch between poll attempts.  The callback reports
 * whether the library still had runnable work after that dispatch, so the
 * round trip can tell progress from a stalled peer. */
typedef bool (*host_x11_pump_fn)(void *context);

/* Speak X11 on `fd`, an already connected stream of the instance's own
 * listener (the caller adopted the peer end with xsv_adopt_client).  The
 * connection takes ownership of `fd` in every case: on failure it closes the
 * stream and returns NULL. */
struct host_x11 *host_x11_open(int fd, const uint8_t *cookie, size_t cookie_len,
                               host_x11_pump_fn pump, void *pump_context);
/* Speak X11 on an XWM-role stream adopted with XSV_CLIENT_XWM.  The role
 * connection completes standard Setup with empty auth name and data as the XWM role. */
struct host_x11 *host_x11_open_empty_auth(int fd, host_x11_pump_fn pump,
                                          void *pump_context);
void host_x11_close(struct host_x11 *x11);

bool host_x11_is_broken(const struct host_x11 *x11);
uint32_t host_x11_root(const struct host_x11 *x11);

/* A client resource ID reserved from the connection's ID range.  The caller
 * names the resource it creates; the index is unique per connection. */
uint32_t host_x11_new_id(const struct host_x11 *x11, uint32_t index);

/* Send one complete request; returns its answer sequence number, or 0 when the
 * stream failed. */
uint16_t host_x11_send(struct host_x11 *x11, const uint8_t *request,
                       size_t length);

/* Read messages until the reply for `sequence` arrives.  Events are discarded
 * and an X error on the way ends the round trip; the first error code stays
 * available through `host_x11_take_error`. */
bool host_x11_await_reply(struct host_x11 *x11, uint16_t sequence, uint8_t *reply,
                          size_t reply_capacity, size_t *reply_length);

/* InternAtom with create-if-absent; 0 when the round trip failed. */
uint32_t host_x11_intern_atom(struct host_x11 *x11, const char *name);

/* Return the first error code the server reported since the previous call and
 * clear it; 0 when none. */
uint8_t host_x11_take_error(struct host_x11 *x11);

/* Run one host loop iteration without waiting for a reply. */
void host_x11_pump(struct host_x11 *x11);
bool host_x11_pump_progress(struct host_x11 *x11);

static inline void host_x11_put16(uint8_t *out, uint16_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)(value >> 8);
}

static inline void host_x11_put32(uint8_t *out, uint32_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)((value >> 8) & 0xffu);
    out[2] = (uint8_t)((value >> 16) & 0xffu);
    out[3] = (uint8_t)(value >> 24);
}

static inline uint16_t host_x11_get16(const uint8_t *in) {
    return (uint16_t)((uint16_t)in[0] | ((uint16_t)in[1] << 8));
}

static inline uint32_t host_x11_get32(const uint8_t *in) {
    return (uint32_t)in[0] | ((uint32_t)in[1] << 8) | ((uint32_t)in[2] << 16) |
           ((uint32_t)in[3] << 24);
}

#endif /* XSV_HOST_X11_H */
