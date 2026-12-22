/*
 * Shared X11 wire helpers for the ABI v2 D host fixture.
 *
 * The fixture links the installed libxserver.so and includes the installed
 * headers; it never reads the build tree.  Only the core X11 requests needed
 * for the D observations are implemented here.
 */
#ifndef D_HOST_COMMON_H
#define D_HOST_COMMON_H

#include <stddef.h>
#include <stdint.h>

/* One VisualType record from the Setup reply.  `render_argb` carries the alpha channel
 * mask in the trailing VisualType word, which the core protocol leaves unused. */
typedef struct {
    int present;
    uint32_t id;
    uint8_t visual_class; /* 4 is TrueColor */
    uint8_t bits_per_rgb;
    uint16_t entries;
    uint32_t red_mask;
    uint32_t green_mask;
    uint32_t blue_mask;
    uint32_t alpha_mask;
} xvisual;

typedef struct {
    int fd;
    int big_endian;
    uint32_t base;
    uint32_t mask;
    uint32_t root;
    uint16_t width;
    uint16_t height;
    xvisual depth32_visual; /* first VisualType advertised for depth 32 */
} xconn;

typedef void (*pump_proc)(void);

/* The ABI loop differs between the v1 and v2 builds; each one installs its
 * own nonblocking pump here so wire waits keep the instance serviced. */
void x_set_pump(pump_proc pump);
void x_fail(const char *format, ...);

uint16_t x_get16(const xconn *client, const uint8_t *bytes);
uint32_t x_get32(const xconn *client, const uint8_t *bytes);
void x_put16(const xconn *client, uint8_t *bytes, uint16_t value);
void x_put32(const xconn *client, uint8_t *bytes, uint32_t value);

/* socketpair(2); returns the server-side descriptor and stores the client end. */
int x_socketpair(int *client_fd);

/* Standard X11 Setup.  Returns the status byte: 1 on success.  Failures still
 * drain the reply so the stream stays aligned. */
int x_setup(xconn *client, int fd, int big_endian, const uint8_t *name,
            size_t name_len, const uint8_t *data, size_t data_len);

void x_send(xconn *client, const uint8_t *bytes, size_t count);

/* Read one reply, skipping interleaved events; fails on an X error. */
uint8_t *x_reply(xconn *client, size_t *total);

uint32_t x_intern(xconn *client, const char *name);
int x_query_extension(xconn *client, const char *name, uint8_t *major);
/* Names are stored NUL-separated in `names`; returns the number of names. */
int x_list_extensions(xconn *client, char *names, size_t capacity);

uint32_t x_get_input_focus(xconn *client);

void x_create_window(xconn *client, uint32_t wid, uint32_t parent, int depth,
                     int x, int y, unsigned width, unsigned height,
                     uint32_t event_mask);
void x_create_window_with_colormap(xconn *client, uint32_t wid, uint32_t parent,
                                   int depth, int x, int y, unsigned width,
                                   unsigned height, uint32_t visual,
                                   uint32_t colormap);
void x_create_colormap(xconn *client, uint32_t mid, uint32_t window,
                       uint32_t visual);
void x_map_window(xconn *client, uint32_t wid);
void x_create_gc(xconn *client, uint32_t gc, uint32_t drawable,
                 uint32_t foreground);
void x_poly_fill_rectangle(xconn *client, uint32_t drawable, uint32_t gc,
                           int x, int y, unsigned width, unsigned height);
void x_change_event_mask(xconn *client, uint32_t window, uint32_t event_mask);
uint32_t x_all_event_masks(xconn *client, uint32_t window);

void x_set_selection_owner(xconn *client, uint32_t owner, uint32_t selection);
uint32_t x_get_selection_owner(xconn *client, uint32_t selection);

typedef struct {
    int present;      /* GetProperty found the property */
    uint32_t type;    /* None (0) when absent */
    uint32_t format;  /* 0 when absent; 8/16/32 when present */
    uint32_t items;   /* zero is a legitimate empty property */
    uint32_t bytes_after;
    uint32_t value;   /* first 32-bit item when present with that format */
} xproperty;

void x_change_property32(xconn *client, uint32_t window, uint32_t property,
                         uint32_t type, uint32_t value);
/* Replace with a zero-item property; it exists but has no value. */
void x_change_property32_empty(xconn *client, uint32_t window,
                               uint32_t property, uint32_t type);
void x_get_property(xconn *client, uint32_t window, uint32_t property,
                    xproperty *out);

/* BIG-REQUESTS Enable; returns 1 when the server accepted it. */
int x_big_requests_enable(xconn *client, uint8_t major_opcode);

/* Event mask bits used by the D checks. */
#define X_SUBSTRUCTURE_NOTIFY (1u << 19)
#define X_SUBSTRUCTURE_REDIRECT (1u << 20)
#define X_PROPERTY_CHANGE (1u << 22)
#define X_CW_EVENT_MASK (1u << 11)

#define X_BAD_ACCESS 10

#endif
