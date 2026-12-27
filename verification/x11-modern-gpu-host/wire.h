/*
 * Minimal X11 wire client for the GPU host fixture.
 *
 * The host drives DRI3/Present itself over an authenticated local endpoint,
 * so the fixture depends on neither Xlib nor wlroots.
 */
#ifndef GPU_HOST_WIRE_H
#define GPU_HOST_WIRE_H

#include <stddef.h>
#include <stdint.h>

typedef struct {
    int present;
    uint32_t id;
    uint8_t visual_class;
    uint8_t bits_per_rgb;
    uint16_t entries;
    uint32_t red_mask;
    uint32_t green_mask;
    uint32_t blue_mask;
    uint32_t alpha_mask;
} wire_visual;

typedef struct wire_client wire_client;
typedef void (*wire_pump_fn)(void *user);
typedef void (*wire_event_fn)(void *user, const uint8_t *packet, size_t length);

struct wire_client {
    int fd;
    int big_endian;
    uint32_t base;
    uint32_t mask;
    uint32_t root;
    uint16_t width;
    uint16_t height;
    wire_visual depth32_visual;
    int pending_fds[16];
    int pending_fd_count;
    int pending_error;
    wire_pump_fn pump;
    void *pump_user;
    wire_event_fn event_cb;
    void *event_user;
};

void wire_fail(const char *format, ...);
uint16_t wire_get16(const wire_client *client, const uint8_t *bytes);
uint32_t wire_get32(const wire_client *client, const uint8_t *bytes);
void wire_put16(const wire_client *client, uint8_t *bytes, uint16_t value);
void wire_put32(const wire_client *client, uint8_t *bytes, uint32_t value);
int wire_socketpair(int *client_fd);
void wire_init(wire_client *client, int fd, wire_pump_fn pump, void *pump_user,
               wire_event_fn event_cb, void *event_user);
int wire_setup(wire_client *client, const uint8_t *name, size_t name_len,
               const uint8_t *data, size_t data_len);
void wire_send(wire_client *client, const uint8_t *bytes, size_t count);
void wire_send_with_fd(wire_client *client, const uint8_t *bytes, size_t count,
                       int attached_fd);
int wire_roundtrip(wire_client *client);
int wire_consume_packet(wire_client *client);
uint8_t *wire_wait_reply(wire_client *client, size_t *total, int *error_out);
uint32_t wire_intern(wire_client *client, const char *name);
int wire_query_extension(wire_client *client, const char *name, uint8_t *major);
int wire_list_extensions(wire_client *client, char *names, size_t capacity);
int wire_query_version(wire_client *client, uint8_t major, uint32_t wanted_major,
                       uint32_t wanted_minor, uint32_t *out_major, uint32_t *out_minor);
int wire_sync_initialize(wire_client *client, uint8_t major, uint8_t wanted_major,
                         uint8_t wanted_minor, uint8_t *out_major, uint8_t *out_minor);
uint32_t wire_get_input_focus(wire_client *client);
void wire_create_window(wire_client *client, uint32_t wid, uint32_t parent, int depth,
                        int x, int y, unsigned width, unsigned height,
                        uint32_t event_mask);
void wire_create_window_with_colormap(wire_client *client, uint32_t wid, uint32_t parent,
                                      int depth, int x, int y, unsigned width,
                                      unsigned height, uint32_t visual,
                                      uint32_t colormap);
void wire_create_colormap(wire_client *client, uint32_t mid, uint32_t window,
                          uint32_t visual);
void wire_map_window(wire_client *client, uint32_t wid);
void wire_unmap_window(wire_client *client, uint32_t wid);
void wire_destroy_window(wire_client *client, uint32_t wid);
void wire_configure_size(wire_client *client, uint32_t wid, unsigned width,
                         unsigned height);
void wire_create_gc(wire_client *client, uint32_t gc, uint32_t drawable,
                    uint32_t foreground);
void wire_poly_fill_rectangle(wire_client *client, uint32_t drawable, uint32_t gc,
                              int x, int y, unsigned width, unsigned height);
void wire_free_pixmap(wire_client *client, uint32_t pixmap);

int wire_dri3_open(wire_client *client, uint8_t major, uint32_t drawable,
                   uint32_t provider, int *out_fd, uint32_t *drm_major,
                   uint32_t *drm_minor);
void wire_dri3_pixmap_from_buffers(wire_client *client, uint8_t major, uint32_t pixmap,
                                   uint32_t window, uint16_t width, uint16_t height,
                                   uint8_t depth, uint8_t bpp, uint32_t stride,
                                   uint32_t offset, uint64_t modifier, int dmabuf_fd);
void wire_present_select_input(wire_client *client, uint8_t major, uint32_t eid,
                               uint32_t window, uint32_t mask);
int wire_present_query_capabilities(wire_client *client, uint8_t major, uint32_t target,
                                    uint32_t *capabilities);
void wire_present_pixmap(wire_client *client, uint8_t major, uint32_t window,
                         uint32_t pixmap, uint32_t serial, uint32_t valid,
                         uint32_t update, int16_t x_off, int16_t y_off,
                         uint32_t wait_fence, uint32_t idle_fence, uint32_t options,
                         uint64_t target_msc, uint64_t divisor, uint64_t remainder);

#endif /* GPU_HOST_WIRE_H */
