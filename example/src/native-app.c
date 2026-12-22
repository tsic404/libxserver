/*
 * native-app: a real Wayland client used as the native side of the real-compositor UAT.
 *
 * It creates an xdg-shell toplevel with a wl_shm buffer, reports keyboard
 * focus and key events as JSON lines, and repaints on every key so a delayed
 * X11 presentation cannot be mistaken for a stalled compositor.
 */
#define _GNU_SOURCE
#include <fcntl.h>
#include <getopt.h>
#include <poll.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"

struct app {
    struct wl_display *display;
    struct wl_registry *registry;
    struct wl_compositor *compositor;
    struct wl_shm *shm;
    struct xdg_wm_base *wm_base;
    struct wl_seat *seat;
    struct wl_keyboard *keyboard;
    struct wl_pointer *pointer;
    struct wl_surface *surface;
    struct xdg_surface *xdg_surface;
    struct xdg_toplevel *toplevel;
    struct wl_buffer *buffer;
    FILE *log;
    int width;
    int height;
    int configured;
    uint32_t keyboard_serial;
    /* UAT carriers: a flat colour without the white border, and a drag that
     * asks the compositor for an interactive move (xdg_toplevel.move). */
    bool solid;
    uint32_t color;
    bool move_on_press;
    uint32_t pointer_serial;
    uint32_t last_press_serial;
    bool have_press_serial;
    bool probe_bad_move;
    bool probe_stale_move;
    bool bad_move_sent;
    int32_t pending_axis_discrete[2];
};

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}

static void log_event(struct app *app, const char *format, ...) {
    if (app->log == NULL) {
        return;
    }
    fprintf(app->log, "{\"t_ms\":%llu,", (unsigned long long)now_ms());
    va_list args;
    va_start(args, format);
    vfprintf(app->log, format, args);
    va_end(args);
    fprintf(app->log, "}\n");
    fflush(app->log);
}

static int create_shm_file(size_t size) {
    int fd = memfd_create("native-app", MFD_CLOEXEC);
    if (fd < 0) {
        return -1;
    }
    if (ftruncate(fd, (off_t)size) < 0) {
        close(fd);
        return -1;
    }
    return fd;
}

/* Default: a solid green field with a white border so frame captures are
 * unambiguous.  `--color` selects a flat colour instead (the transparency UAT
 * uses it for the blue background and the cover window). */
static void fill_buffer(struct app *app, uint32_t *pixels) {
    for (int y = 0; y < app->height; y++) {
        for (int x = 0; x < app->width; x++) {
            uint32_t value = app->solid ? app->color : 0xff1f7a1f; /* XRGB */
            if (!app->solid &&
                (x < 6 || y < 6 || x >= app->width - 6 || y >= app->height - 6)) {
                value = 0xffffffff;
            }
            pixels[y * app->width + x] = value;
        }
    }
}

static void ensure_buffer(struct app *app) {
    if (app->buffer != NULL) {
        wl_buffer_destroy(app->buffer);
        app->buffer = NULL;
    }
    if (app->width <= 0 || app->height <= 0) {
        return;
    }
    int stride = app->width * 4;
    size_t size = (size_t)stride * (size_t)app->height;
    int fd = create_shm_file(size);
    if (fd < 0) {
        return;
    }
    uint32_t *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED) {
        close(fd);
        return;
    }
    fill_buffer(app, pixels);
    struct wl_shm_pool *pool = wl_shm_create_pool(app->shm, fd, (int32_t)size);
    if (pool != NULL) {
        app->buffer = wl_shm_pool_create_buffer(pool, 0, app->width, app->height,
                                                stride, WL_SHM_FORMAT_XRGB8888);
        wl_shm_pool_destroy(pool);
    }
    munmap(pixels, size);
    close(fd);
}

static void draw(struct app *app) {
    ensure_buffer(app);
    if (app->buffer == NULL) {
        return;
    }
    wl_surface_attach(app->surface, app->buffer, 0, 0);
    wl_surface_damage_buffer(app->surface, 0, 0, app->width, app->height);
    wl_surface_commit(app->surface);
}

/* ------------------------------------------------------------- listeners */

static void wm_base_ping(void *data, struct xdg_wm_base *wm_base, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(wm_base, serial);
}

static const struct xdg_wm_base_listener wm_base_listener = {.ping = wm_base_ping};

static void xdg_surface_configure(void *data, struct xdg_surface *xdg_surface,
                                  uint32_t serial) {
    struct app *app = data;
    xdg_surface_ack_configure(xdg_surface, serial);
    app->configured = 1;
    log_event(app, "\"event\":\"configure\"");
    draw(app);
    if (app->probe_bad_move && !app->bad_move_sent && app->seat != NULL &&
        app->toplevel != NULL) {
        /* A move request outside any pointer grab must be refused. */
        app->bad_move_sent = true;
        xdg_toplevel_move(app->toplevel, app->seat, 0);
        log_event(app, "\"event\":\"invalid_move_request\"");
    }
}

static const struct xdg_surface_listener xdg_surface_listener = {
    .configure = xdg_surface_configure,
};

static void toplevel_configure(void *data, struct xdg_toplevel *toplevel, int32_t width,
                               int32_t height, struct wl_array *states) {
    (void)toplevel;
    (void)states;
    struct app *app = data;
    if (width > 0) {
        app->width = width;
    }
    if (height > 0) {
        app->height = height;
    }
}

static void toplevel_close(void *data, struct xdg_toplevel *toplevel) {
    (void)toplevel;
    struct app *app = data;
    log_event(app, "\"event\":\"close\"");
    wl_display_disconnect(app->display);
    exit(0);
}

static void toplevel_configure_bounds(void *data, struct xdg_toplevel *toplevel,
                                      int32_t width, int32_t height) {
    (void)data;
    (void)toplevel;
    (void)width;
    (void)height;
}

static void toplevel_wm_capabilities(void *data, struct xdg_toplevel *toplevel,
                                     struct wl_array *capabilities) {
    (void)data;
    (void)toplevel;
    (void)capabilities;
}

static const struct xdg_toplevel_listener toplevel_listener = {
    .configure = toplevel_configure,
    .close = toplevel_close,
    .configure_bounds = toplevel_configure_bounds,
    .wm_capabilities = toplevel_wm_capabilities,
};

static void keyboard_keymap(void *data, struct wl_keyboard *keyboard, uint32_t format,
                            int32_t fd, uint32_t size) {
    (void)data;
    (void)keyboard;
    (void)format;
    (void)size;
    close(fd);
}

static void keyboard_enter(void *data, struct wl_keyboard *keyboard, uint32_t serial,
                           struct wl_surface *surface, struct wl_array *keys) {
    (void)keyboard;
    (void)surface;
    (void)keys;
    struct app *app = data;
    app->keyboard_serial = serial;
    log_event(app, "\"event\":\"focus\",\"in\":true");
}

static void keyboard_leave(void *data, struct wl_keyboard *keyboard, uint32_t serial,
                           struct wl_surface *surface) {
    (void)keyboard;
    (void)surface;
    struct app *app = data;
    app->keyboard_serial = serial;
    log_event(app, "\"event\":\"focus\",\"in\":false");
}

static void keyboard_key(void *data, struct wl_keyboard *keyboard, uint32_t serial,
                         uint32_t time, uint32_t key, uint32_t state) {
    (void)keyboard;
    (void)serial;
    (void)time;
    struct app *app = data;
    log_event(app, "\"event\":\"key\",\"keycode\":%u,\"state\":%u", key, state);
    /* Repaint on input so the compositor keeps presenting frames. */
    if (state == WL_KEYBOARD_KEY_STATE_PRESSED) {
        draw(app);
    }
}

static void keyboard_modifiers(void *data, struct wl_keyboard *keyboard,
                               uint32_t serial, uint32_t depressed, uint32_t latched,
                               uint32_t locked, uint32_t group) {
    (void)data;
    (void)keyboard;
    (void)serial;
    (void)depressed;
    (void)latched;
    (void)locked;
    (void)group;
}

static void keyboard_repeat(void *data, struct wl_keyboard *keyboard, int32_t rate,
                            int32_t delay) {
    (void)data;
    (void)keyboard;
    (void)rate;
    (void)delay;
}

static const struct wl_keyboard_listener keyboard_listener = {
    .keymap = keyboard_keymap,
    .enter = keyboard_enter,
    .leave = keyboard_leave,
    .key = keyboard_key,
    .modifiers = keyboard_modifiers,
    .repeat_info = keyboard_repeat,
};

static void pointer_enter(void *data, struct wl_pointer *pointer, uint32_t serial,
                          struct wl_surface *surface, wl_fixed_t sx, wl_fixed_t sy) {
    struct app *app = data;
    (void)pointer;
    (void)surface;
    (void)sx;
    (void)sy;
    app->pointer_serial = serial;
}

static void pointer_leave(void *data, struct wl_pointer *pointer, uint32_t serial,
                          struct wl_surface *surface) {
    (void)data;
    (void)pointer;
    (void)serial;
    (void)surface;
}

static void pointer_motion(void *data, struct wl_pointer *pointer, uint32_t time,
                           wl_fixed_t sx, wl_fixed_t sy) {
    (void)data;
    (void)pointer;
    (void)time;
    (void)sx;
    (void)sy;
}

static void pointer_button(void *data, struct wl_pointer *pointer, uint32_t serial,
                           uint32_t time, uint32_t button, uint32_t state) {
    (void)pointer;
    (void)time;
    struct app *app = data;
    app->pointer_serial = serial;
    log_event(app, "\"event\":\"pointer_button\",\"button\":%u,\"state\":%u", button,
              state);
    if (state == WL_POINTER_BUTTON_STATE_PRESSED) {
        app->last_press_serial = serial;
        app->have_press_serial = true;
    }
    if (state == WL_POINTER_BUTTON_STATE_PRESSED && button == 1 &&
        app->move_on_press && app->seat != NULL && app->toplevel != NULL) {
        /* A client-initiated move on the press, like a titlebar drag; the
         * compositor keeps the pointer until the button is released. */
        xdg_toplevel_move(app->toplevel, app->seat, serial);
        log_event(app, "\"event\":\"move_request\"");
    }
    if (state == WL_POINTER_BUTTON_STATE_RELEASED && button == 1 &&
        app->probe_stale_move && app->have_press_serial && app->seat != NULL &&
        app->toplevel != NULL) {
        /* Replay the press serial after its button ended: no live grab. */
        app->have_press_serial = false;
        xdg_toplevel_move(app->toplevel, app->seat, app->last_press_serial);
        log_event(app, "\"event\":\"stale_move_request\"");
    }
}

static void pointer_axis(void *data, struct wl_pointer *pointer, uint32_t time,
                         uint32_t axis, wl_fixed_t value) {
    (void)pointer;
    (void)time;
    struct app *app = data;
    int32_t discrete =
        axis < 2 ? app->pending_axis_discrete[axis] : 0;
    log_event(app,
              "\"event\":\"native_axis\",\"axis\":%u,"
              "\"value\":%.17g,\"discrete\":%d",
              axis, wl_fixed_to_double(value), discrete);
    if (axis < 2) {
        app->pending_axis_discrete[axis] = 0;
    }
}

static void pointer_frame(void *data, struct wl_pointer *pointer) {
    (void)data;
    (void)pointer;
}

static void pointer_axis_source(void *data, struct wl_pointer *pointer, uint32_t source) {
    (void)data;
    (void)pointer;
    (void)source;
}

static void pointer_axis_stop(void *data, struct wl_pointer *pointer, uint32_t time,
                              uint32_t axis) {
    (void)data;
    (void)pointer;
    (void)time;
    (void)axis;
}

static void pointer_axis_discrete(void *data, struct wl_pointer *pointer,
                                  uint32_t axis, int32_t discrete) {
    (void)pointer;
    struct app *app = data;
    if (axis < 2) {
        app->pending_axis_discrete[axis] = discrete;
    }
}

static const struct wl_pointer_listener pointer_listener = {
    .enter = pointer_enter,
    .leave = pointer_leave,
    .motion = pointer_motion,
    .button = pointer_button,
    .axis = pointer_axis,
    .frame = pointer_frame,
    .axis_source = pointer_axis_source,
    .axis_stop = pointer_axis_stop,
    .axis_discrete = pointer_axis_discrete,
};

static void seat_capabilities(void *data, struct wl_seat *seat, uint32_t capabilities) {
    struct app *app = data;
    if ((capabilities & WL_SEAT_CAPABILITY_KEYBOARD) && app->keyboard == NULL) {
        app->keyboard = wl_seat_get_keyboard(seat);
        wl_keyboard_add_listener(app->keyboard, &keyboard_listener, app);
    }
    if ((capabilities & WL_SEAT_CAPABILITY_POINTER) && app->pointer == NULL) {
        app->pointer = wl_seat_get_pointer(seat);
        wl_pointer_add_listener(app->pointer, &pointer_listener, app);
    }
    log_event(app, "\"event\":\"seat_capabilities\",\"capabilities\":%u", capabilities);
}

static void seat_name(void *data, struct wl_seat *seat, const char *name) {
    (void)data;
    (void)seat;
    (void)name;
}

static const struct wl_seat_listener seat_listener = {
    .capabilities = seat_capabilities,
    .name = seat_name,
};

static void registry_global(void *data, struct wl_registry *registry, uint32_t name,
                            const char *interface, uint32_t version) {
    struct app *app = data;
    if (strcmp(interface, wl_compositor_interface.name) == 0) {
        app->compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
    } else if (strcmp(interface, wl_shm_interface.name) == 0) {
        app->shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    } else if (strcmp(interface, xdg_wm_base_interface.name) == 0) {
        uint32_t bind_version = version < 3 ? version : 3;
        app->wm_base = wl_registry_bind(registry, name, &xdg_wm_base_interface,
                                        bind_version);
        xdg_wm_base_add_listener(app->wm_base, &wm_base_listener, app);
    } else if (strcmp(interface, wl_seat_interface.name) == 0) {
        uint32_t bind_version = version < 5 ? version : 5;
        app->seat = wl_registry_bind(registry, name, &wl_seat_interface, bind_version);
        wl_seat_add_listener(app->seat, &seat_listener, app);
    }
}

static void registry_global_remove(void *data, struct wl_registry *registry,
                                   uint32_t name) {
    (void)data;
    (void)registry;
    (void)name;
}

static const struct wl_registry_listener registry_listener = {
    .global = registry_global,
    .global_remove = registry_global_remove,
};

int main(int argc, char *argv[]) {
    struct app app = {
        .width = 300,
        .height = 200,
    };
    const char *log_path = NULL;
    int exit_after_ms = 15000;
    static const struct option options[] = {
        {"log", required_argument, NULL, 'l'},
        {"exit-after-ms", required_argument, NULL, 'e'},
        {"width", required_argument, NULL, 'w'},
        {"height", required_argument, NULL, 'h'},
        {"color", required_argument, NULL, 'c'},
        {"move-on-press", no_argument, NULL, 'm'},
        {"probe-bad-move", no_argument, NULL, 'B'},
        {"probe-stale-move", no_argument, NULL, 'S'},
        {NULL, 0, NULL, 0},
    };
    int option = 0;
    while ((option = getopt_long(argc, argv, "", options, NULL)) != -1) {
        switch (option) {
        case 'l': log_path = optarg; break;
        case 'e': exit_after_ms = atoi(optarg); break;
        case 'w': app.width = atoi(optarg); break;
        case 'h': app.height = atoi(optarg); break;
        case 'c': {
            unsigned int value = 0;
            if (sscanf(optarg, "%6x", &value) != 1) {
                fprintf(stderr, "native-app: --color wants RRGGBB\n");
                return 2;
            }
            app.color = 0xff000000u | value;
            app.solid = true;
            break;
        }
        case 'm': app.move_on_press = true; break;
        case 'B': app.probe_bad_move = true; break;
        case 'S': app.probe_stale_move = true; break;
        default: return 2;
        }
    }
    if (log_path != NULL) {
        app.log = fopen(log_path, "w");
        if (app.log == NULL) {
            perror("log");
            return 1;
        }
    }
    app.display = wl_display_connect(NULL);
    if (app.display == NULL) {
        fprintf(stderr, "native-app: cannot connect to the compositor\n");
        return 1;
    }
    app.registry = wl_display_get_registry(app.display);
    wl_registry_add_listener(app.registry, &registry_listener, &app);
    wl_display_roundtrip(app.display);
    if (app.compositor == NULL || app.shm == NULL || app.wm_base == NULL) {
        fprintf(stderr, "native-app: missing required globals\n");
        return 1;
    }
    app.surface = wl_compositor_create_surface(app.compositor);
    app.xdg_surface = xdg_wm_base_get_xdg_surface(app.wm_base, app.surface);
    xdg_surface_add_listener(app.xdg_surface, &xdg_surface_listener, &app);
    app.toplevel = xdg_surface_get_toplevel(app.xdg_surface);
    xdg_toplevel_add_listener(app.toplevel, &toplevel_listener, &app);
    xdg_toplevel_set_title(app.toplevel, "native-app");
    xdg_toplevel_set_app_id(app.toplevel, "org.tsic.libxserver.native");
    wl_surface_commit(app.surface);
    log_event(&app, "\"event\":\"created\",\"width\":%d,\"height\":%d", app.width,
              app.height);
    printf("NATIVE_READY\n");
    fflush(stdout);

    uint64_t start = now_ms();
    while (now_ms() - start < (uint64_t)exit_after_ms) {
        if (wl_display_dispatch_pending(app.display) < 0) {
            break;
        }
        struct pollfd pfd = {.fd = wl_display_get_fd(app.display), .events = POLLIN};
        int ready = poll(&pfd, 1, 50);
        if (ready > 0) {
            while (wl_display_prepare_read(app.display) != 0) {
                wl_display_dispatch_pending(app.display);
            }
            wl_display_flush(app.display);
            if (poll(&pfd, 1, 0) > 0) {
                wl_display_read_events(app.display);
            } else {
                wl_display_cancel_read(app.display);
            }
            wl_display_dispatch_pending(app.display);
        } else {
            wl_display_flush(app.display);
        }
    }
    log_event(&app, "\"event\":\"closing\"");
    if (app.log != NULL) {
        fclose(app.log);
    }
    wl_display_disconnect(app.display);
    return 0;
}
