/*
 * input-driver: a real Wayland client that feeds the example compositor's
 * seat through the standard virtual-input protocols.
 *
 * It runs a small line script (`motion X Y`, `button N press|release`,
 * `key CODE press|release`, `sleep MS`).  Events travel the normal wlroots
 * seat/cursor path exactly like hardware input; the compositor has no
 * test-only input branch.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <getopt.h>
#include <poll.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>
#include "virtual-keyboard-unstable-v1-client-protocol.h"
#include "wlr-virtual-pointer-unstable-v1-client-protocol.h"
#include "xsv-virtual-touch-v1-client-protocol.h"

struct driver {
    struct wl_display *display;
    struct wl_registry *registry;
    struct wl_seat *seat;
    struct zwp_virtual_keyboard_manager_v1 *keyboard_manager;
    struct zwp_virtual_keyboard_v1 *keyboard;
    struct zwlr_virtual_pointer_manager_v1 *pointer_manager;
    struct zwlr_virtual_pointer_v1 *pointers[4];
    size_t pointer_count;
    size_t active_pointer;
    struct xsv_virtual_touch_v1 *touch;
    FILE *log;
    uint32_t depressed_modifiers;
    uint32_t group;
    int extent_width;
    int extent_height;
};

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}

static void log_event(struct driver *driver, const char *format, ...) {
    if (driver->log == NULL) {
        return;
    }
    fprintf(driver->log, "{\"t_ms\":%llu,", (unsigned long long)now_ms());
    va_list args;
    va_start(args, format);
    vfprintf(driver->log, format, args);
    va_end(args);
    fprintf(driver->log, "}\n");
    fflush(driver->log);
}

static const char *keymap_text(const char *variant) {
    if (strcmp(variant, "deep") == 0) {
        return
            "xkb_keymap {\n"
            " xkb_keycodes { <ESC> = 9; <AC01> = 38; <LFSH> = 50;"
            " <LALT> = 64; <CAPS> = 66; <FK01> = 67; };\n"
            " xkb_types { include \"complete\" };\n"
            " xkb_compat { include \"complete\" };\n"
            " xkb_symbols {\n"
            "  name[Group1]=\"English (US)\";\n"
            "  name[Group2]=\"Second\";\n"
            "  key <AC01> { type[Group1]=\"FOUR_LEVEL\", type[Group2]=\"ONE_LEVEL\","
            " [ a, A, b, B ], [ q ] };\n"
            "  key <LFSH> { [ Shift_L ] };\n"
            "  key <CAPS> { [ ISO_Next_Group ] };\n"
            "  key <LALT> { [ Alt_L ] };\n"
            "  key <FK01> { [ F1 ] };\n"
            "  key <ESC> { [ Escape ] };\n"
            " };\n"
            "};\n";
    }
    if (strcmp(variant, "multi") == 0) {
        return
            "xkb_keymap {\n"
            " xkb_keycodes { <ESC> = 9; <AC01> = 38; <LFSH> = 50;"
            " <LALT> = 64; <CAPS> = 66; <FK01> = 67; };\n"
            " xkb_types { include \"complete\" };\n"
            " xkb_compat { include \"complete\" };\n"
            " xkb_symbols {\n"
            "  name[Group1]=\"English (US)\";\n"
            "  name[Group2]=\"Second\";\n"
            "  key <AC01> { type[Group1]=\"TWO_LEVEL\", type[Group2]=\"ONE_LEVEL\","
            " [ { a, b }, A ], [ q ] };\n"
            "  key <LFSH> { [ Shift_L ] };\n"
            "  key <CAPS> { [ ISO_Next_Group ] };\n"
            "  key <LALT> { [ Alt_L ] };\n"
            "  key <FK01> { [ F1 ] };\n"
            "  key <ESC> { [ Escape ] };\n"
            " };\n"
            "};\n";
    }
    if (strcmp(variant, "three") == 0) {
        return
            "xkb_keymap {\n"
            " xkb_keycodes { <ESC> = 9; <AC01> = 38; <LFSH> = 50;"
            " <LALT> = 64; <CAPS> = 66; <FK01> = 67; };\n"
            " xkb_types { include \"complete\" };\n"
            " xkb_compat { include \"complete\" };\n"
            " xkb_symbols {\n"
            "  name[Group1]=\"English (US)\";\n"
            "  name[Group2]=\"Second\";\n"
            "  name[Group3]=\"Third\";\n"
            "  key <AC01> { type[Group1]=\"ALPHABETIC\", type[Group2]=\"ONE_LEVEL\","
            " type[Group3]=\"ONE_LEVEL\", [ a, A ], [ q ], [ w ] };\n"
            "  key <LFSH> { [ Shift_L ] };\n"
            "  key <CAPS> { [ ISO_Next_Group ] };\n"
            "  key <LALT> { [ Alt_L ] };\n"
            "  key <FK01> { [ F1 ] };\n"
            "  key <ESC> { [ Escape ] };\n"
            " };\n"
            "};\n";
    }
    if (strcmp(variant, "long") == 0) {
        return
            "xkb_keymap {\n"
            " xkb_keycodes { <ESC> = 9; <AC01> = 38; <LFSH> = 50;"
            " <LALT> = 64; <CAPS> = 66; <FK01> = 67; };\n"
            " xkb_types { include \"complete\" };\n"
            " xkb_compat { include \"complete\" };\n"
            " xkb_symbols {\n"
            "  name[Group1]=\"English (United States of America)\";\n"
            "  name[Group2]=\"Second\";\n"
            "  key <AC01> { type[Group1]=\"ALPHABETIC\", type[Group2]=\"ONE_LEVEL\","
            " [ a, A ], [ q ] };\n"
            "  key <LFSH> { [ Shift_L ] };\n"
            "  key <CAPS> { [ ISO_Next_Group ] };\n"
            "  key <LALT> { [ Alt_L ] };\n"
            "  key <FK01> { [ F1 ] };\n"
            "  key <ESC> { [ Escape ] };\n"
            " };\n"
            "};\n";
    }
    return
        "xkb_keymap {\n"
        " xkb_keycodes { <ESC> = 9; <AC01> = 38; <LFSH> = 50;"
        " <LALT> = 64; <CAPS> = 66; <FK01> = 67; };\n"
        " xkb_types { include \"complete\" };\n"
        " xkb_compat { include \"complete\" };\n"
        " xkb_symbols {\n"
        "  name[Group1]=\"English (US)\";\n"
        "  name[Group2]=\"Second\";\n"
        "  key <AC01> { type[Group1]=\"ALPHABETIC\", type[Group2]=\"ONE_LEVEL\","
        " [ a, A ], [ q ] };\n"
        "  key <LFSH> { [ Shift_L ] };\n"
        "  key <CAPS> { [ ISO_Next_Group ] };\n"
        "  key <LALT> { [ Alt_L ] };\n"
        "  key <FK01> { [ F1 ] };\n"
        "  key <ESC> { [ Escape ] };\n"
        " };\n"
        "};\n";
}

static int create_keymap_fd(const char *variant, size_t *size_out) {
    struct xkb_context *context = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    if (context == NULL) {
        return -1;
    }
    struct xkb_keymap *keymap = xkb_keymap_new_from_string(
        context, keymap_text(variant), XKB_KEYMAP_FORMAT_TEXT_V1,
        XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (keymap == NULL) {
        xkb_context_unref(context);
        return -1;
    }
    char *text = xkb_keymap_get_as_string(keymap, XKB_KEYMAP_FORMAT_TEXT_V1);
    if (text == NULL) {
        xkb_keymap_unref(keymap);
        xkb_context_unref(context);
        return -1;
    }
    size_t size = strlen(text) + 1;
    int fd = memfd_create("input-driver-keymap", MFD_CLOEXEC);
    if (fd >= 0 && ftruncate(fd, (off_t)size) == 0) {
        void *mapped = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
        if (mapped != MAP_FAILED) {
            memcpy(mapped, text, size);
            munmap(mapped, size);
            *size_out = size;
        } else {
            close(fd);
            fd = -1;
        }
    }
    free(text);
    xkb_keymap_unref(keymap);
    xkb_context_unref(context);
    return fd;
}

static void send_keymap(struct driver *driver, const char *variant) {
    size_t keymap_size = 0;
    int keymap_fd = create_keymap_fd(variant, &keymap_size);
    if (keymap_fd < 0) {
        fprintf(stderr, "input-driver: keymap %s failed\n", variant);
        return;
    }
    zwp_virtual_keyboard_v1_keymap(driver->keyboard,
                                   WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1,
                                   keymap_fd, (uint32_t)keymap_size);
    close(keymap_fd);
    log_event(driver, "\"event\":\"keymap\",\"variant\":\"%s\"", variant);
}

static void registry_global(void *data, struct wl_registry *registry, uint32_t name,
                            const char *interface, uint32_t version) {
    (void)version;
    struct driver *driver = data;
    if (strcmp(interface, wl_seat_interface.name) == 0) {
        driver->seat = wl_registry_bind(registry, name, &wl_seat_interface, 5);
    } else if (strcmp(interface, zwp_virtual_keyboard_manager_v1_interface.name) == 0) {
        driver->keyboard_manager = wl_registry_bind(
            registry, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
    } else if (strcmp(interface, zwlr_virtual_pointer_manager_v1_interface.name) == 0) {
        driver->pointer_manager = wl_registry_bind(
            registry, name, &zwlr_virtual_pointer_manager_v1_interface, 2);
    } else if (strcmp(interface, xsv_virtual_touch_v1_interface.name) == 0) {
        driver->touch =
            wl_registry_bind(registry, name, &xsv_virtual_touch_v1_interface, 1);
    }
}

static void registry_remove(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data;
    (void)registry;
    (void)name;
}

static const struct wl_registry_listener registry_listener = {
    .global = registry_global,
    .global_remove = registry_remove,
};

static void sleep_ms(int milliseconds) {
    struct timespec ts = {
        .tv_sec = milliseconds / 1000,
        .tv_nsec = (long)(milliseconds % 1000) * 1000000L,
    };
    while (nanosleep(&ts, &ts) < 0 && errno == EINTR) {
    }
}

static bool wait_for_compositor(struct driver *driver) {
    while (wl_display_prepare_read(driver->display) != 0) {
        if (wl_display_dispatch_pending(driver->display) < 0) {
            return false;
        }
    }
    wl_display_flush(driver->display);
    struct pollfd pfd = {.fd = wl_display_get_fd(driver->display), .events = POLLIN};
    if (poll(&pfd, 1, 100) > 0) {
        wl_display_read_events(driver->display);
    } else {
        wl_display_cancel_read(driver->display);
    }
    return wl_display_dispatch_pending(driver->display) >= 0;
}

static uint32_t modifier_bit(int evdev_keycode) {
    switch (evdev_keycode) {
    case 42:
    case 54:
        return 1u << 0; /* Shift */
    case 58:
        return 1u << 1; /* Caps Lock */
    case 29:
    case 97:
        return 1u << 2; /* Control */
    case 56:
    case 100:
        return 1u << 3; /* Alt */
    case 125:
    case 126:
        return 1u << 6; /* Super */
    default:
        return 0;
    }
}

static unsigned long key_to_time(void) {
    return (unsigned long)(now_ms() & 0xffffffffu);
}

static bool run_script(struct driver *driver, const char *script_path) {
    bool use_stdin = strcmp(script_path, "-") == 0;
    FILE *script = use_stdin ? stdin : fopen(script_path, "r");
    if (script == NULL) {
        perror(script_path);
        return false;
    }
    log_event(driver, "\"event\":\"keyboard_ready\"");
    char line[256];
    while (fgets(line, sizeof(line), script) != NULL) {
        char *command = strtok(line, " \t\r\n");
        if (command == NULL || command[0] == '#') {
            continue;
        }
        if (strcmp(command, "quit") == 0) {
            break;
        }
        if (strcmp(command, "motion") == 0) {
            int x = atoi(strtok(NULL, " \t\r\n"));
            int y = atoi(strtok(NULL, " \t\r\n"));
            struct zwlr_virtual_pointer_v1 *pointer =
                driver->pointers[driver->active_pointer];
            zwlr_virtual_pointer_v1_motion_absolute(
                pointer, key_to_time(), (uint32_t)x, (uint32_t)y,
                (uint32_t)driver->extent_width, (uint32_t)driver->extent_height);
            zwlr_virtual_pointer_v1_frame(pointer);
            log_event(driver,
                      "\"event\":\"motion\",\"x\":%d,\"y\":%d,\"pointer\":%zu",
                      x, y, driver->active_pointer);
        } else if (strcmp(command, "button") == 0) {
            int button = atoi(strtok(NULL, " \t\r\n"));
            char *state = strtok(NULL, " \t\r\n");
            uint32_t value = (state != NULL && strcmp(state, "release") == 0)
                                 ? WL_POINTER_BUTTON_STATE_RELEASED
                                 : WL_POINTER_BUTTON_STATE_PRESSED;
            struct zwlr_virtual_pointer_v1 *pointer =
                driver->pointers[driver->active_pointer];
            zwlr_virtual_pointer_v1_button(pointer, key_to_time(),
                                           (uint32_t)button, value);
            zwlr_virtual_pointer_v1_frame(pointer);
            log_event(driver,
                      "\"event\":\"button\",\"button\":%d,\"state\":\"%s\","
                      "\"pointer\":%zu",
                      button,
                      value == WL_POINTER_BUTTON_STATE_PRESSED ? "press"
                                                               : "release",
                      driver->active_pointer);
        } else if (strcmp(command, "pointer") == 0) {
            char *action = strtok(NULL, " \t\r\n");
            if (action == NULL) {
                fprintf(stderr, "input-driver: pointer needs ACTION\n");
            } else if (strcmp(action, "select") == 0) {
                char *index_text = strtok(NULL, " \t\r\n");
                size_t index = index_text != NULL
                                   ? (size_t)strtoul(index_text, NULL, 10)
                                   : 0;
                if (index < driver->pointer_count) {
                    driver->active_pointer = index;
                    log_event(driver,
                              "\"event\":\"pointer_select\",\"pointer\":%zu",
                              index);
                } else {
                    log_event(driver,
                              "\"event\":\"input_error\","
                              "\"command\":\"pointer\",\"reason\":\"range\"");
                }
            } else if (strcmp(action, "create") == 0) {
                if (driver->pointer_count <
                    sizeof(driver->pointers) / sizeof(driver->pointers[0])) {
                    driver->pointers[driver->pointer_count] =
                        zwlr_virtual_pointer_manager_v1_create_virtual_pointer(
                            driver->pointer_manager, driver->seat);
                    driver->pointer_count++;
                    wl_display_roundtrip(driver->display);
                    log_event(driver,
                              "\"event\":\"pointer_created\",\"count\":%zu",
                              driver->pointer_count);
                } else {
                    log_event(driver,
                              "\"event\":\"input_error\","
                              "\"command\":\"pointer\",\"reason\":\"limit\"");
                }
            } else {
                fprintf(stderr, "input-driver: unknown pointer action %s\n",
                        action);
            }
        } else if (strcmp(command, "axis") == 0) {
            char *axis_text = strtok(NULL, " \t\r\n");
            char *value_text = strtok(NULL, " \t\r\n");
            if (axis_text == NULL || value_text == NULL) {
                fprintf(stderr, "input-driver: axis needs AXIS VALUE\n");
            } else {
                uint32_t axis = strcmp(axis_text, "horizontal") == 0
                                    ? WL_POINTER_AXIS_HORIZONTAL_SCROLL
                                    : WL_POINTER_AXIS_VERTICAL_SCROLL;
                double value = strtod(value_text, NULL);
                wl_fixed_t fixed = wl_fixed_from_double(value);
                struct zwlr_virtual_pointer_v1 *pointer =
                    driver->pointers[driver->active_pointer];
                zwlr_virtual_pointer_v1_axis(pointer, key_to_time(),
                                             axis, fixed);
                zwlr_virtual_pointer_v1_frame(pointer);
                log_event(driver,
                          "\"event\":\"axis\",\"axis\":\"%s\","
                          "\"value\":%.17g,\"fixed\":%d,\"discrete\":0",
                          axis_text, value, (int)fixed);
            }
        } else if (strcmp(command, "wheel") == 0) {
            char *axis_text = strtok(NULL, " \t\r\n");
            char *value_text = strtok(NULL, " \t\r\n");
            char *discrete_text = strtok(NULL, " \t\r\n");
            if (axis_text == NULL || value_text == NULL ||
                discrete_text == NULL) {
                fprintf(stderr, "input-driver: wheel needs AXIS VALUE DISCRETE\n");
            } else {
                uint32_t axis = strcmp(axis_text, "horizontal") == 0
                                    ? WL_POINTER_AXIS_HORIZONTAL_SCROLL
                                    : WL_POINTER_AXIS_VERTICAL_SCROLL;
                double value = strtod(value_text, NULL);
                int32_t discrete = atoi(discrete_text);
                wl_fixed_t fixed = wl_fixed_from_double(value);
                struct zwlr_virtual_pointer_v1 *pointer =
                    driver->pointers[driver->active_pointer];
                zwlr_virtual_pointer_v1_axis(pointer, key_to_time(),
                                             axis, fixed);
                /* The protocol carries wheel steps; wlroots expands each
                 * step to WLR_POINTER_AXIS_DISCRETE_STEP (120) internally. */
                zwlr_virtual_pointer_v1_axis_discrete(pointer,
                                                      key_to_time(), axis,
                                                      fixed, discrete / 120);
                zwlr_virtual_pointer_v1_frame(pointer);
                log_event(driver,
                          "\"event\":\"wheel\",\"axis\":\"%s\","
                          "\"value\":%.17g,\"discrete\":%d",
                          axis_text, value, discrete);
            }
        } else if (strcmp(command, "group") == 0) {
            int group = atoi(strtok(NULL, " \t\r\n"));
            driver->group = (uint32_t)(group & 3);
            zwp_virtual_keyboard_v1_modifiers(driver->keyboard,
                                              driver->depressed_modifiers, 0,
                                              0, driver->group);
            log_event(driver,
                      "\"event\":\"keyboard_group\",\"group\":%u",
                      driver->group);
        } else if (strcmp(command, "keymap") == 0) {
            char *variant = strtok(NULL, " \t\r\n");
            if (variant == NULL) {
                fprintf(stderr, "input-driver: keymap needs VARIANT\n");
            } else {
                send_keymap(driver, variant);
            }
        } else if (strcmp(command, "key") == 0) {
            int code = atoi(strtok(NULL, " \t\r\n"));
            char *state = strtok(NULL, " \t\r\n");
            uint32_t value = (state != NULL && strcmp(state, "release") == 0)
                                 ? WL_KEYBOARD_KEY_STATE_RELEASED
                                 : WL_KEYBOARD_KEY_STATE_PRESSED;
            zwp_virtual_keyboard_v1_key(driver->keyboard, key_to_time(),
                                        (uint32_t)code, value);
            /* The protocol asks the client to describe the resulting modifier
             * state; wlr_keyboard does not derive it from key events. */
            uint32_t bit = modifier_bit(code);
            if (bit != 0) {
                if (value == WL_KEYBOARD_KEY_STATE_PRESSED) {
                    driver->depressed_modifiers |= bit;
                } else {
                    driver->depressed_modifiers &= ~bit;
                }
                zwp_virtual_keyboard_v1_modifiers(driver->keyboard,
                                                  driver->depressed_modifiers, 0,
                                                  0, driver->group);
            }
            log_event(driver, "\"event\":\"key\",\"keycode\":%d,\"state\":\"%s\"",
                      code, value == WL_KEYBOARD_KEY_STATE_PRESSED ? "press"
                                                                  : "release");
        } else if (strcmp(command, "touch") == 0) {
            char *action = strtok(NULL, " \t\r\n");
            char *id_text = strtok(NULL, " \t\r\n");
            if (driver->touch == NULL) {
                log_event(driver,
                          "\"event\":\"input_error\",\"command\":\"touch\","
                          "\"reason\":\"unavailable\"");
            } else if (action == NULL || id_text == NULL) {
                fprintf(stderr, "input-driver: touch needs ACTION ID [X Y]\n");
            } else {
                int32_t id = (int32_t)atoi(id_text);
                if (strcmp(action, "down") == 0 ||
                    strcmp(action, "motion") == 0) {
                    char *x_text = strtok(NULL, " \t\r\n");
                    char *y_text = strtok(NULL, " \t\r\n");
                    if (x_text == NULL || y_text == NULL) {
                        fprintf(stderr,
                                "input-driver: touch %s needs ID X Y\n",
                                action);
                    } else {
                        int x = atoi(x_text);
                        int y = atoi(y_text);
                        double nx = (double)x / (double)driver->extent_width;
                        double ny = (double)y / (double)driver->extent_height;
                        if (strcmp(action, "down") == 0) {
                            xsv_virtual_touch_v1_down(
                                driver->touch, id, wl_fixed_from_double(nx),
                                wl_fixed_from_double(ny));
                        } else {
                            xsv_virtual_touch_v1_motion(
                                driver->touch, id, wl_fixed_from_double(nx),
                                wl_fixed_from_double(ny));
                        }
                        xsv_virtual_touch_v1_frame(driver->touch);
                        log_event(driver,
                                  "\"event\":\"touch\",\"action\":\"%s\","
                                  "\"id\":%d,\"x\":%d,\"y\":%d",
                                  action, id, x, y);
                    }
                } else if (strcmp(action, "up") == 0) {
                    xsv_virtual_touch_v1_up(driver->touch, id);
                    xsv_virtual_touch_v1_frame(driver->touch);
                    log_event(driver,
                              "\"event\":\"touch\",\"action\":\"up\","
                              "\"id\":%d",
                              id);
                } else {
                    fprintf(stderr,
                            "input-driver: unknown touch action %s\n", action);
                }
            }
        } else if (strcmp(command, "sleep") == 0) {
            int milliseconds = atoi(strtok(NULL, " \t\r\n"));
            wl_display_flush(driver->display);
            sleep_ms(milliseconds);
        } else if (strcmp(command, "roundtrip") == 0) {
            wl_display_roundtrip(driver->display);
        } else {
            fprintf(stderr, "input-driver: unknown command %s\n", command);
        }
        wl_display_flush(driver->display);
        wl_display_roundtrip(driver->display);
        if (!wait_for_compositor(driver)) {
            break;
        }
    }
    if (!use_stdin) {
        fclose(script);
    }
    log_event(driver, "\"event\":\"script_done\"");
    return true;
}

int main(int argc, char *argv[]) {
    struct driver driver = {
        .extent_width = 1024,
        .extent_height = 600,
    };
    const char *script_path = NULL;
    const char *log_path = NULL;
    static const struct option options[] = {
        {"script", required_argument, NULL, 's'},
        {"log", required_argument, NULL, 'l'},
        {"extent", required_argument, NULL, 'e'},
        {NULL, 0, NULL, 0},
    };
    int option = 0;
    while ((option = getopt_long(argc, argv, "", options, NULL)) != -1) {
        switch (option) {
        case 's': script_path = optarg; break;
        case 'l': log_path = optarg; break;
        case 'e': sscanf(optarg, "%dx%d", &driver.extent_width, &driver.extent_height); break;
        default: return 2;
        }
    }
    if (script_path == NULL) {
        fprintf(stderr, "usage: input-driver --script PATH [--log PATH]\n");
        return 2;
    }
    if (log_path != NULL) {
        driver.log = fopen(log_path, "w");
        if (driver.log == NULL) {
            perror("log");
            return 1;
        }
    }
    driver.display = wl_display_connect(NULL);
    if (driver.display == NULL) {
        fprintf(stderr, "input-driver: cannot connect\n");
        return 1;
    }
    driver.registry = wl_display_get_registry(driver.display);
    wl_registry_add_listener(driver.registry, &registry_listener, &driver);
    wl_display_roundtrip(driver.display);
    if (driver.seat == NULL || driver.keyboard_manager == NULL ||
        driver.pointer_manager == NULL) {
        fprintf(stderr, "input-driver: missing virtual input globals\n");
        return 1;
    }
    driver.keyboard =
        zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(driver.keyboard_manager,
                                                                driver.seat);
    send_keymap(&driver, "two");
    driver.pointers[0] =
        zwlr_virtual_pointer_manager_v1_create_virtual_pointer(
            driver.pointer_manager, driver.seat);
    driver.pointer_count = 1;
    wl_display_roundtrip(driver.display);
    log_event(&driver, "\"event\":\"ready\",\"touch\":%s",
              driver.touch != NULL ? "true" : "false");
    bool ok = run_script(&driver, script_path);
    for (size_t index = 0; index < driver.pointer_count; index++) {
        zwlr_virtual_pointer_v1_destroy(driver.pointers[index]);
    }
    if (driver.touch != NULL) {
        xsv_virtual_touch_v1_destroy(driver.touch);
    }
    zwp_virtual_keyboard_v1_destroy(driver.keyboard);
    wl_display_flush(driver.display);
    wl_display_disconnect(driver.display);
    if (driver.log != NULL) {
        fclose(driver.log);
    }
    return ok ? 0 : 1;
}
