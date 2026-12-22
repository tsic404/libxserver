/*
 * host-input-client: an independent Xlib/XInput2 client for the host-input UAT.
 *
 * It opens two mapped windows A and B, negotiates XI2 2.3, selects the
 * session-local host input slaves by ID, and logs every XI2/core event and query.
 */
#define _POSIX_C_SOURCE 200809L

#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/keysym.h>
#include <X11/XKBlib.h>
#include <X11/extensions/XInput2.h>

#include <errno.h>
#include <math.h>
#include <poll.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static FILE *log_file;
static Display *display;
/* Core input is observed on a connection that never negotiates XInput2.
 * libXi installs its XI1 wire converter over event types 0-16 when a
 * connection queries XInputExtension, and this server reports
 * first_event = 0, so core KeyPress would be decoded with XI1 layout. */
static Display *core_display;
static Window root_window;
static Window window_a;
static Window window_b;
static GC gc_a;
static GC gc_b;
static int xi_opcode = -1;
static bool xkb_available;
static uint32_t paint_generation;
/* XI2 key and core compat key events describe the same commit with the
 * pre-consumption group snapshot.  They arrive on two connections, so keep a
 * small window of XI2 key events and match the core event by time and key. */
#define KEY_GROUP_HISTORY 32
struct key_group_entry {
    Time time;
    unsigned int keycode;
    bool press;
    int group;
};
static struct key_group_entry key_groups[KEY_GROUP_HISTORY];
static size_t key_group_next;

static void remember_key_group(const XIDeviceEvent *event, int evtype) {
    struct key_group_entry *entry = &key_groups[key_group_next];
    entry->time = event->time;
    entry->keycode = event->detail;
    entry->press = evtype == XI_KeyPress;
    entry->group = (int)event->group.effective;
    key_group_next = (key_group_next + 1) % KEY_GROUP_HISTORY;
}

static bool find_key_group(Time time, unsigned int keycode, bool press,
                           int *group) {
    for (size_t index = 0; index < KEY_GROUP_HISTORY; index++) {
        const struct key_group_entry *entry = &key_groups[index];
        if (entry->time == time && entry->keycode == keycode &&
            entry->press == press) {
            *group = entry->group;
            return true;
        }
    }
    return false;
}

struct selected_devices {
    int pointer_id;
    int pointer_ids[4];
    size_t pointer_count;
    int keyboard_id;
    int touch_id;
};

static struct selected_devices selected;

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u;
}

static void log_event(const char *format, ...) {
    if (log_file == NULL) {
        return;
    }
    fprintf(log_file, "{\"t_ms\":%llu,", (unsigned long long)now_ms());
    va_list args;
    va_start(args, format);
    vfprintf(log_file, format, args);
    va_end(args);
    fprintf(log_file, "}\n");
    fflush(log_file);
}

static const char *window_name(Window window) {
    if (window == window_a) return "A";
    if (window == window_b) return "B";
    if (window == root_window) return "root";
    return "other";
}

static const char *xi_event_name(int evtype) {
    switch (evtype) {
    case XI_Motion: return "XI_Motion";
    case XI_ButtonPress: return "XI_ButtonPress";
    case XI_ButtonRelease: return "XI_ButtonRelease";
    case XI_KeyPress: return "XI_KeyPress";
    case XI_KeyRelease: return "XI_KeyRelease";
    case XI_Enter: return "XI_Enter";
    case XI_Leave: return "XI_Leave";
    case XI_FocusIn: return "XI_FocusIn";
    case XI_FocusOut: return "XI_FocusOut";
    case XI_HierarchyChanged: return "XI_HierarchyChanged";
    case XI_DeviceChanged: return "XI_DeviceChanged";
    case XI_TouchBegin: return "XI_TouchBegin";
    case XI_TouchUpdate: return "XI_TouchUpdate";
    case XI_TouchEnd: return "XI_TouchEnd";
    case XI_TouchOwnership: return "XI_TouchOwnership";
    default: return "XI_Other";
    }
}

static void paint_window(Window window, GC gc, unsigned long color,
                         const char *reason) {
    XSetForeground(core_display, gc, color);
    XFillRectangle(core_display, window, gc, 0, 0, 200, 150);
    XFlush(core_display);
    paint_generation++;
    log_event("\"event\":\"painted\",\"window\":\"%s\",\"gen\":%u,"
              "\"reason\":\"%s\"",
              window_name(window), paint_generation, reason);
}

static int select_window_events(Window window) {
    int count = 0;
    XIEventMask masks[8];
    unsigned char pointer_masks[4][XIMaskLen(XI_LASTEVENT)];
    unsigned char keyboard_mask[XIMaskLen(XI_LASTEVENT)];
    unsigned char touch_mask[XIMaskLen(XI_LASTEVENT)];
    memset(masks, 0, sizeof(masks));
    for (size_t index = 0; index < selected.pointer_count; index++) {
        if (selected.pointer_ids[index] <= 0) {
            continue;
        }
        memset(pointer_masks[index], 0, sizeof(pointer_masks[index]));
        XISetMask(pointer_masks[index], XI_Motion);
        XISetMask(pointer_masks[index], XI_ButtonPress);
        XISetMask(pointer_masks[index], XI_ButtonRelease);
        masks[count++] = (XIEventMask){
            .deviceid = selected.pointer_ids[index],
            .mask_len = sizeof(pointer_masks[index]),
            .mask = pointer_masks[index],
        };
    }
    if (selected.keyboard_id > 0) {
        memset(keyboard_mask, 0, sizeof(keyboard_mask));
        XISetMask(keyboard_mask, XI_KeyPress);
        XISetMask(keyboard_mask, XI_KeyRelease);
        masks[count++] = (XIEventMask){
            .deviceid = selected.keyboard_id,
            .mask_len = sizeof(keyboard_mask),
            .mask = keyboard_mask,
        };
    }
    if (selected.touch_id > 0) {
        memset(touch_mask, 0, sizeof(touch_mask));
        XISetMask(touch_mask, XI_TouchBegin);
        XISetMask(touch_mask, XI_TouchUpdate);
        XISetMask(touch_mask, XI_TouchEnd);
        XISetMask(touch_mask, XI_TouchOwnership);
        masks[count++] = (XIEventMask){
            .deviceid = selected.touch_id,
            .mask_len = sizeof(touch_mask),
            .mask = touch_mask,
        };
    }
    int result = XISelectEvents(display, window, masks, count);
    XFlush(display);
    return result;
}

static void select_devices(int pointer_id, int second_pointer_id,
                           int keyboard_id, int touch_id) {
    selected.pointer_id = pointer_id;
    selected.pointer_ids[0] = pointer_id;
    selected.pointer_ids[1] = second_pointer_id;
    selected.pointer_count = second_pointer_id > 0 ? 2 : 1;
    selected.keyboard_id = keyboard_id;
    selected.touch_id = touch_id;
    int result_a = select_window_events(window_a);
    int result_b = select_window_events(window_b);
    unsigned char root_mask[XIMaskLen(XI_LASTEVENT)];
    memset(root_mask, 0, sizeof(root_mask));
    XISetMask(root_mask, XI_HierarchyChanged);
    XIEventMask root_masks[1] = {
        {
            .deviceid = XIAllDevices,
            .mask_len = sizeof(root_mask),
            .mask = root_mask,
        },
    };
    XISelectEvents(display, root_window, root_masks, 1);
    unsigned char changed_mask[XIMaskLen(XI_LASTEVENT)];
    memset(changed_mask, 0, sizeof(changed_mask));
    XISetMask(changed_mask, XI_DeviceChanged);
    XIEventMask changed_masks[2] = {
        {.deviceid = 2, .mask_len = sizeof(changed_mask), .mask = changed_mask},
        {.deviceid = 3, .mask_len = sizeof(changed_mask), .mask = changed_mask},
    };
    XISelectEvents(display, root_window, changed_masks, 2);
    XSync(display, False);
    log_event("\"event\":\"selected\",\"pointer\":%d,\"keyboard\":%d,"
              "\"touch\":%d,\"second_pointer\":%d,\"result_a\":%d,\"result_b\":%d",
              pointer_id, keyboard_id, touch_id, second_pointer_id, result_a,
              result_b);
}

static void log_devices(void) {
    int count = 0;
    XIDeviceInfo *info = XIQueryDevice(display, XIAllDevices, &count);
    fprintf(log_file, "{\"t_ms\":%llu,\"event\":\"devices\",\"count\":%d,"
                      "\"devices\":[",
            (unsigned long long)now_ms(), count);
    for (int i = 0; i < count; i++) {
        fprintf(log_file,
                "%s{\"id\":%d,\"name\":\"%s\",\"use\":\"%s\","
                "\"attachment\":%d,\"enabled\":%s,\"classes\":%d}",
                i == 0 ? "" : ",", info[i].deviceid, info[i].name,
                info[i].use == XIMasterPointer     ? "master_pointer"
                : info[i].use == XIMasterKeyboard  ? "master_keyboard"
                : info[i].use == XISlavePointer    ? "slave_pointer"
                : info[i].use == XISlaveKeyboard   ? "slave_keyboard"
                : info[i].use == XIFloatingSlave   ? "floating_slave"
                                                   : "slave",
                info[i].attachment, info[i].enabled ? "true" : "false",
                info[i].num_classes);
    }
    fprintf(log_file, "]}\n");
    fflush(log_file);
    if (info != NULL) {
        XIFreeDeviceInfo(info);
    }
}

static void log_keys(const char *tag) {
    char tag_field[80] = "";
    if (tag != NULL && tag[0] != '\0') {
        snprintf(tag_field, sizeof(tag_field), ",\"tag\":\"%s\"", tag);
    }
    int per_keycode = 0;
    KeySym *mapping = XGetKeyboardMapping(display, 38, 2, &per_keycode);
    fprintf(log_file,
            "{\"t_ms\":%llu,\"event\":\"keys\",\"first_keycode\":38,"
            "\"count\":2,\"keysyms_per_keycode\":%d%s,\"rows\":[",
            (unsigned long long)now_ms(), per_keycode, tag_field);
    for (int key_index = 0; key_index < 2; key_index++) {
        fprintf(log_file, "%s[", key_index == 0 ? "" : ",");
        for (int col = 0; col < per_keycode; col++) {
            KeySym sym = mapping != NULL
                             ? mapping[key_index * per_keycode + col]
                             : NoSymbol;
            fprintf(log_file, "%s%lu", col == 0 ? "" : ",",
                    (unsigned long)sym);
        }
        fprintf(log_file, "]");
    }
    fprintf(log_file, "]}\n");
    fflush(log_file);
    if (mapping != NULL) {
        XFree(mapping);
    }
    if (xkb_available) {
        XkbStateRec state;
        memset(&state, 0, sizeof(state));
        Status status = XkbGetState(display, XkbUseCoreKbd, &state);
        log_event("\"event\":\"xkb_state\",\"status\":%d,\"group\":%d,"
                  "\"locked_group\":%d,\"latched_group\":%d%s,"
                  "\"mods\":%u,\"locked_mods\":%u,\"latched_mods\":%u",
                  (int)status, state.group, state.locked_group,
                  state.latched_group, tag_field, (unsigned)state.mods,
                  (unsigned)state.locked_mods, (unsigned)state.latched_mods);
    }
}

static void log_device_event(const char *event_name, int evtype,
                             XIDeviceEvent *event) {
    const char *window = window_name(event->event);
    fprintf(log_file,
            "{\"t_ms\":%llu,\"event\":\"xi_event\",\"name\":\"%s\","
            "\"evtype\":%d,\"deviceid\":%d,\"sourceid\":%d,\"detail\":%d,"
            "\"window\":\"%s\",\"event_window\":%lu,\"root\":%lu,"
            "\"root_x\":%.17g,\"root_y\":%.17g,"
            "\"event_x\":%.17g,\"event_y\":%.17g,"
            "\"flags\":%d,\"mods\":%u,\"group\":%u,"
            "\"valuators\":[",
            (unsigned long long)now_ms(), event_name, evtype,
            event->deviceid, event->sourceid, event->detail, window,
            (unsigned long)event->event, (unsigned long)event->root,
            event->root_x, event->root_y, event->event_x, event->event_y,
            event->flags, (unsigned)event->mods.effective,
            (unsigned)event->group.effective);
    bool first = true;
    int value_index = 0;
    for (int axis = 0; axis < event->valuators.mask_len * 8; axis++) {
        if (!XIMaskIsSet(event->valuators.mask, axis)) {
            continue;
        }
        double value = event->valuators.values[value_index++];
        int64_t fixed = (int64_t)llround(value * 4294967296.0);
        fprintf(log_file,
                "%s{\"axis\":%d,\"value\":%.17g,\"fixed\":%lld}",
                first ? "" : ",", axis, value, (long long)fixed);
        first = false;
    }
    fprintf(log_file, "]}\n");
    fflush(log_file);
}

static void handle_xi_event(XEvent *xevent) {
    if (xevent->xcookie.extension != xi_opcode) {
        return;
    }
    int evtype = ((XIEvent *)xevent->xcookie.data)->evtype;
    if (evtype == XI_HierarchyChanged) {
        XIHierarchyEvent *event = (XIHierarchyEvent *)xevent->xcookie.data;
        fprintf(log_file,
                "{\"t_ms\":%llu,\"event\":\"hierarchy\",\"flags\":%d,"
                "\"num_info\":%d,\"info\":[",
                (unsigned long long)now_ms(), event->flags, event->num_info);
        for (int i = 0; i < event->num_info; i++) {
            fprintf(log_file,
                    "%s{\"deviceid\":%d,\"attachment\":%d,\"use\":%d,"
                    "\"enabled\":%s,\"flags\":%d}",
                    i == 0 ? "" : ",", event->info[i].deviceid,
                    event->info[i].attachment, event->info[i].use,
                    event->info[i].enabled ? "true" : "false",
                    event->info[i].flags);
        }
        fprintf(log_file, "]}\n");
        fflush(log_file);
        return;
    }
    if (evtype == XI_DeviceChanged) {
        XIDeviceChangedEvent *event =
            (XIDeviceChangedEvent *)xevent->xcookie.data;
        log_event("\"event\":\"device_changed\",\"deviceid\":%d,"
                  "\"sourceid\":%d,\"reason\":%d,\"num_classes\":%d",
                  event->deviceid, event->sourceid, event->reason,
                  event->num_classes);
        return;
    }
    if (evtype == XI_TouchOwnership) {
        XITouchOwnershipEvent *event =
            (XITouchOwnershipEvent *)xevent->xcookie.data;
        log_event("\"event\":\"xi_touch_ownership\",\"deviceid\":%d,"
                  "\"sourceid\":%d,\"touchid\":%u,\"window\":\"%s\","
                  "\"flags\":%d",
                  event->deviceid, event->sourceid, event->touchid,
                  window_name(event->event), event->flags);
        return;
    }
    XIDeviceEvent *event = (XIDeviceEvent *)xevent->xcookie.data;
    if (evtype == XI_KeyPress || evtype == XI_KeyRelease) {
        remember_key_group(event, evtype);
    }
    if (evtype == XI_Motion || evtype == XI_ButtonPress ||
        evtype == XI_ButtonRelease || evtype == XI_KeyPress ||
        evtype == XI_KeyRelease || evtype == XI_TouchBegin ||
        evtype == XI_TouchUpdate || evtype == XI_TouchEnd ||
        evtype == XI_Enter || evtype == XI_Leave ||
        evtype == XI_FocusIn || evtype == XI_FocusOut) {
        log_device_event(xi_event_name(evtype), evtype, event);
    }
}

static void handle_core_event(XEvent *event) {
    if (event->type == Expose) {
        if (event->xexpose.window == window_a) {
            paint_window(window_a, gc_a, 0x2244cc, "expose");
        } else if (event->xexpose.window == window_b) {
            paint_window(window_b, gc_b, 0xcc4422, "expose");
        }
    } else if (event->type == ButtonPress || event->type == ButtonRelease ||
               event->type == MotionNotify) {
        const char *type = event->type == ButtonPress
                               ? "ButtonPress"
                               : event->type == ButtonRelease ? "ButtonRelease"
                                                              : "MotionNotify";
        log_event("\"event\":\"core_pointer\",\"type\":\"%s\","
                  "\"window\":\"%s\",\"button\":%u",
                  type, window_name(event->xbutton.window),
                  event->type == MotionNotify ? 0u : event->xbutton.button);
    } else if (event->type == KeyPress || event->type == KeyRelease) {
        XKeyEvent key_event = event->xkey;
        unsigned int raw_state = (unsigned int)key_event.state;
        int xkb_group = 0;
        if (!find_key_group(key_event.time, key_event.keycode,
                            key_event.type == KeyPress, &xkb_group) &&
            xkb_available) {
            XkbStateRec state;
            memset(&state, 0, sizeof(state));
            if (XkbGetState(core_display, XkbUseCoreKbd, &state) ==
                Success) {
                xkb_group = state.group;
            }
        }
        /* The library's core KeyPress state carries only button/modifier
         * bits, so fold the server's XKB group into the state before
         * XLookupString resolves the symbol. */
        key_event.state =
            XkbBuildCoreState(raw_state, (unsigned int)xkb_group);
        char buffer[16] = {0};
        KeySym keysym = NoSymbol;
        int length = XLookupString(&key_event, buffer, sizeof(buffer) - 1,
                                   &keysym, NULL);
        if (length < 0) {
            length = 0;
        }
        buffer[length] = '\0';
        log_event("\"event\":\"core_key\",\"type\":\"%s\",\"window\":\"%s\","
                  "\"keycode\":%u,\"state\":%u,\"xkb_group\":%d,"
                  "\"root_x\":%d,\"root_y\":%d,\"keysym\":%lu,"
                  "\"text\":\"%s\"",
                  key_event.type == KeyPress ? "press" : "release",
                  window_name(key_event.window), key_event.keycode,
                  raw_state, xkb_group, key_event.x_root, key_event.y_root,
                  (unsigned long)keysym, buffer);
    } else if (event->type == MapNotify) {
        log_event("\"event\":\"mapped\",\"window\":\"%s\",\"xid\":%lu",
                  window_name(event->xmap.window),
                  (unsigned long)event->xmap.window);
    }
}

static void drain_xi_events(void) {
    while (XPending(display) > 0) {
        XEvent event;
        XNextEvent(display, &event);
        if (event.type == GenericEvent) {
            if (XGetEventData(display, &event.xcookie)) {
                handle_xi_event(&event);
                XFreeEventData(display, &event.xcookie);
            }
        }
    }
}

static void drain_core_events(void) {
    while (XPending(core_display) > 0) {
        XEvent event;
        XNextEvent(core_display, &event);
        handle_core_event(&event);
    }
}

static bool process_command(char *line, bool *quit) {
    while (*line == ' ' || *line == '\t' || *line == '\r') {
        line++;
    }
    size_t length = strlen(line);
    while (length > 0 &&
           (line[length - 1] == ' ' || line[length - 1] == '\t' ||
            line[length - 1] == '\r')) {
        line[--length] = '\0';
    }
    if (length == 0) {
        return true;
    }
    char *command = strtok(line, " \t");
    if (command == NULL) {
        return true;
    }
    if (strcmp(command, "select") == 0 || strcmp(command, "select2") == 0) {
        bool two_pointers = strcmp(command, "select2") == 0;
        char *pointer_text = strtok(NULL, " \t");
        char *second_pointer_text =
            two_pointers ? strtok(NULL, " \t") : NULL;
        char *keyboard_text = strtok(NULL, " \t");
        char *touch_text = strtok(NULL, " \t");
        if (pointer_text == NULL ||
            (two_pointers && second_pointer_text == NULL) ||
            keyboard_text == NULL || touch_text == NULL) {
            log_event("\"event\":\"command_error\",\"command\":\"select\"");
            return false;
        }
        select_devices(atoi(pointer_text),
                       two_pointers ? atoi(second_pointer_text) : 0,
                       atoi(keyboard_text), atoi(touch_text));
    } else if (strcmp(command, "devices") == 0) {
        log_devices();
    } else if (strcmp(command, "query-keys") == 0) {
        char *tag = strtok(NULL, " \t");
        log_keys(tag);
    } else if (strcmp(command, "query-state") == 0) {
        char *tag = strtok(NULL, " \t");
        char tag_field[80] = "";
        if (tag != NULL && tag[0] != '\0') {
            snprintf(tag_field, sizeof(tag_field), ",\"tag\":\"%s\"", tag);
        }
        if (xkb_available) {
            XkbStateRec state;
            memset(&state, 0, sizeof(state));
            Status status = XkbGetState(display, XkbUseCoreKbd, &state);
            log_event("\"event\":\"xkb_state\",\"status\":%d,\"group\":%d,"
                      "\"locked_group\":%d,\"latched_group\":%d%s,"
                      "\"mods\":%u,\"locked_mods\":%u,\"latched_mods\":%u",
                      (int)status, state.group, state.locked_group,
                      state.latched_group, tag_field, (unsigned)state.mods,
                      (unsigned)state.locked_mods,
                      (unsigned)state.latched_mods);
        } else {
            log_event("\"event\":\"xkb_state\",\"status\":-1");
        }
    } else if (strcmp(command, "quit") == 0) {
        *quit = true;
    } else {
        log_event("\"event\":\"command_error\",\"command\":\"%s\"", command);
        return false;
    }
    return true;
}

int main(int argc, char *argv[]) {
    const char *log_path = NULL;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--log") == 0 && i + 1 < argc) {
            log_path = argv[++i];
        } else {
            fprintf(stderr, "usage: %s --log PATH\n", argv[0]);
            return 2;
        }
    }
    if (log_path == NULL) {
        fprintf(stderr, "--log PATH is required\n");
        return 2;
    }
    log_file = fopen(log_path, "w");
    if (log_file == NULL) {
        perror(log_path);
        return 1;
    }
    display = XOpenDisplay(NULL);
    if (display == NULL) {
        fprintf(stderr, "cannot open the authenticated X11 display\n");
        fclose(log_file);
        return 1;
    }
    core_display = XOpenDisplay(NULL);
    if (core_display == NULL) {
        fprintf(stderr, "cannot open the core X11 connection\n");
        XCloseDisplay(display);
        fclose(log_file);
        return 1;
    }
    int event_base = 0;
    int error_base = 0;
    int major = 2;
    int minor = 3;
    if (!XQueryExtension(display, "XInputExtension", &xi_opcode, &event_base,
                         &error_base) ||
        XIQueryVersion(display, &major, &minor) != Success) {
        fprintf(stderr, "XInput2 is unavailable\n");
        XCloseDisplay(display);
        fclose(log_file);
        return 1;
    }
    int xkb_opcode = 0;
    int xkb_event_base = 0;
    int xkb_error_base = 0;
    int xkb_major = XkbMajorVersion;
    int xkb_minor = XkbMinorVersion;
    xkb_available = XkbQueryExtension(core_display, &xkb_opcode,
                                      &xkb_event_base,
                                      &xkb_error_base, &xkb_major,
                                      &xkb_minor) != 0;
    log_event("\"event\":\"connected\",\"xi_major\":%d,\"xi_minor\":%d,"
              "\"xi_opcode\":%d,\"xkb\":%s",
              major, minor, xi_opcode, xkb_available ? "true" : "false");

    root_window = DefaultRootWindow(core_display);
    window_a = XCreateSimpleWindow(core_display, root_window, 100, 100, 200,
                                   150,
                                   0, BlackPixel(core_display, 0),
                                   BlackPixel(core_display, 0));
    window_b = XCreateSimpleWindow(core_display, root_window, 600, 100, 200,
                                   150,
                                   0, BlackPixel(core_display, 0),
                                   BlackPixel(core_display, 0));
    gc_a = XCreateGC(core_display, window_a, 0, NULL);
    gc_b = XCreateGC(core_display, window_b, 0, NULL);
    XSelectInput(core_display, window_a,
                 KeyPressMask | KeyReleaseMask | ButtonPressMask |
                     ButtonReleaseMask | PointerMotionMask | ExposureMask |
                     StructureNotifyMask);
    XSelectInput(core_display, window_b,
                 KeyPressMask | KeyReleaseMask | ButtonPressMask |
                     ButtonReleaseMask | PointerMotionMask | ExposureMask |
                     StructureNotifyMask);
    XMapWindow(core_display, window_a);
    XMapWindow(core_display, window_b);
    XSync(core_display, False);
    paint_window(window_a, gc_a, 0x2244cc, "initial");
    paint_window(window_b, gc_b, 0xcc4422, "initial");
    log_event("\"event\":\"mapped\",\"a\":%lu,\"b\":%lu,\"root\":%lu,"
              "\"a_geometry\":[100,100,200,150],"
              "\"b_geometry\":[600,100,200,150]",
              (unsigned long)window_a, (unsigned long)window_b,
              (unsigned long)root_window);

    char line[256];
    size_t line_len = 0;
    bool quit = false;
    while (!quit) {
        drain_xi_events();
        drain_core_events();
        struct pollfd fds[3] = {
            {.fd = ConnectionNumber(display), .events = POLLIN},
            {.fd = ConnectionNumber(core_display), .events = POLLIN},
            {.fd = STDIN_FILENO, .events = POLLIN},
        };
        int ready = poll(fds, 3, 50);
        if (ready < 0) {
            if (errno == EINTR) {
                continue;
            }
            break;
        }
        if ((fds[0].revents & POLLIN) != 0) {
            drain_xi_events();
        }
        if ((fds[1].revents & POLLIN) != 0) {
            drain_core_events();
        }
        if ((fds[2].revents & POLLIN) != 0) {
            char chunk[128];
            ssize_t got = read(STDIN_FILENO, chunk, sizeof(chunk));
            if (got > 0) {
                for (ssize_t index = 0; index < got; index++) {
                    if (chunk[index] == '\n') {
                        line[line_len] = '\0';
                        if (!process_command(line, &quit)) {
                            log_event("\"event\":\"command_error\","
                                      "\"line\":\"%s\"",
                                      line);
                        }
                        line_len = 0;
                    } else if (line_len + 1 < sizeof(line)) {
                        line[line_len++] = chunk[index];
                    }
                }
            }
        }
        if ((fds[2].revents & (POLLHUP | POLLERR)) != 0 &&
            (fds[2].revents & POLLIN) == 0) {
            break;
        }
    }
    drain_xi_events();
    drain_core_events();
    XDestroyWindow(core_display, window_a);
    XDestroyWindow(core_display, window_b);
    XFreeGC(core_display, gc_a);
    XFreeGC(core_display, gc_b);
    XCloseDisplay(core_display);
    XCloseDisplay(display);
    log_event("\"event\":\"closed\"");
    fclose(log_file);
    return 0;
}
