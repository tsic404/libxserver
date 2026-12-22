/*
 * Independent XCB 1.17 clients for the input_pairing_v2 wire path.
 *
 * Each process connects on fd 0, reports phase bytes on fd 3 and follows
 * commands read from fd 4.  The host runs one or two independent connections
 * to exercise paired release, covering, focus changes, cancellation and
 * unmap/remap receipt invalidation.
 */
#include <xcb/xcb.h>
#include <xcb/xcbext.h>

#include <sys/uio.h>

#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define CHECK(condition, ...)                                                  \
    do {                                                                       \
        if (!(condition)) {                                                    \
            fprintf(stderr, "FAIL pairing-xcb-client: ");                      \
            fprintf(stderr, __VA_ARGS__);                                      \
            fprintf(stderr, "\n");                                             \
            exit(1);                                                           \
        }                                                                      \
    } while (0)

static void signal_byte(char value)
{
    CHECK(write(3, &value, 1) == 1, "ready-pipe write failed");
}

static char wait_command(char expected)
{
    for (;;) {
        struct pollfd pfd = {.fd = 4, .events = POLLIN};
        int ready = poll(&pfd, 1, 5000);
        CHECK(ready > 0, "timed out waiting for command %c", expected);
        char value = 0;
        ssize_t got = read(4, &value, 1);
        CHECK(got == 1, "command-pipe read %zd", got);
        CHECK(value == expected, "unexpected command %c (wanted %c)", value,
              expected);
        return value;
    }
}

static int connection_fd(xcb_connection_t *connection)
{
    return xcb_get_file_descriptor(connection);
}

static void sync_connection(xcb_connection_t *connection)
{
    xcb_get_input_focus_cookie_t cookie = xcb_get_input_focus(connection);
    xcb_generic_error_t *error = NULL;
    xcb_get_input_focus_reply_t *reply =
        xcb_get_input_focus_reply(connection, cookie, &error);
    CHECK(reply != NULL, "GetInputFocus reply was empty");
    CHECK(error == NULL, "GetInputFocus failed with %u", error ? error->error_code : 0);
    free(error);
    free(reply);
}

static xcb_generic_event_t *wait_event(xcb_connection_t *connection, int timeout_ms)
{
    int fd = connection_fd(connection);
    for (;;) {
        xcb_generic_event_t *event = xcb_poll_for_event(connection);
        if (event != NULL) {
            return event;
        }
        struct pollfd pfd = {.fd = fd, .events = POLLIN};
        int ready = poll(&pfd, 1, timeout_ms);
        if (ready == 0) {
            return NULL;
        }
        CHECK(ready > 0, "connection poll failed");
    }
}

static xcb_generic_event_t *next_event(xcb_connection_t *connection)
{
    xcb_generic_event_t *event = wait_event(connection, 5000);
    CHECK(event != NULL, "timed out waiting for an XCB event");
    return event;
}

static void expect_no_event(xcb_connection_t *connection)
{
    sync_connection(connection);
    xcb_generic_event_t *event = wait_event(connection, 150);
    CHECK(event == NULL, "unexpected extra event type %u",
          event ? (unsigned)(event->response_type & 0x7f) : 0);
}

static xcb_extension_t xinput_extension = {"XInputExtension", 0};
static xcb_extension_t xkb_extension = {"XKEYBOARD", 0};

static int little_endian(xcb_connection_t *connection)
{
    return xcb_get_setup(connection)->image_byte_order ==
           XCB_IMAGE_ORDER_LSB_FIRST;
}

static void put16(xcb_connection_t *connection, uint8_t *bytes, size_t offset,
                  uint16_t value)
{
    if (little_endian(connection)) {
        bytes[offset] = (uint8_t)value;
        bytes[offset + 1] = (uint8_t)(value >> 8);
    } else {
        bytes[offset] = (uint8_t)(value >> 8);
        bytes[offset + 1] = (uint8_t)value;
    }
}

static void put32(xcb_connection_t *connection, uint8_t *bytes, size_t offset,
                  uint32_t value)
{
    if (little_endian(connection)) {
        for (int i = 0; i < 4; i++) {
            bytes[offset + (size_t)i] = (uint8_t)(value >> (8 * i));
        }
    } else {
        for (int i = 0; i < 4; i++) {
            bytes[offset + (size_t)i] = (uint8_t)(value >> (8 * (3 - i)));
        }
    }
}

static uint16_t get16(xcb_connection_t *connection, const uint8_t *bytes,
                      size_t offset)
{
    return little_endian(connection)
               ? (uint16_t)(bytes[offset] | (bytes[offset + 1] << 8))
               : (uint16_t)((bytes[offset] << 8) | bytes[offset + 1]);
}

static uint32_t get32(xcb_connection_t *connection, const uint8_t *bytes,
                      size_t offset)
{
    uint32_t value = 0;
    for (int i = 0; i < 4; i++) {
        int shift = little_endian(connection) ? 8 * i : 8 * (3 - i);
        value |= (uint32_t)bytes[offset + (size_t)i] << shift;
    }
    return value;
}

static unsigned int send_extension(xcb_connection_t *connection,
                                   xcb_extension_t *extension, uint8_t minor,
                                   uint8_t *request, size_t length, int isvoid)
{
    put16(connection, request, 2, (uint16_t)(length / 4));
    /* xcb_send_request may access vector[-1] and vector[-2]. */
    struct iovec parts[3];
    parts[2].iov_base = request;
    parts[2].iov_len = length;
    xcb_protocol_request_t metadata = {
        .count = 1,
        .ext = extension,
        .opcode = minor,
        .isvoid = isvoid,
    };
    unsigned int sequence =
        xcb_send_request(connection, 0, &parts[2], &metadata);
    CHECK(sequence != 0, "raw %s request %u failed", extension->name, minor);
    xcb_flush(connection);
    return sequence;
}

static unsigned int send_xinput(xcb_connection_t *connection, uint8_t major,
                                uint8_t minor, uint8_t *request,
                                size_t length, int isvoid)
{
    (void)major;
    return send_extension(connection, &xinput_extension, minor, request,
                          length, isvoid);
}

static void negotiate_xi2_2_3(xcb_connection_t *connection)
{
    static const char name[] = "XInputExtension";
    xcb_query_extension_cookie_t cookie =
        xcb_query_extension(connection, (uint16_t)strlen(name), name);
    xcb_query_extension_reply_t *extension =
        xcb_query_extension_reply(connection, cookie, NULL);
    CHECK(extension != NULL && extension->present,
          "XInputExtension is not present");
    xinput_extension.global_id = extension->major_opcode;
    uint8_t major = extension->major_opcode;
    free(extension);

    uint8_t request[8] = {0};
    request[0] = major;
    request[1] = 47;
    put16(connection, request, 4, 2);
    put16(connection, request, 6, 3);
    unsigned int sequence = send_xinput(connection, major, 47, request,
                                        sizeof(request), 0);
    xcb_generic_error_t *error = NULL;
    uint8_t *reply = xcb_wait_for_reply(connection, sequence, &error);
    CHECK(reply != NULL && error == NULL, "XIQueryVersion failed");
    CHECK(get16(connection, reply, 8) == 2 && get16(connection, reply, 10) >= 2,
          "XIQueryVersion returned %u.%u", get16(connection, reply, 8),
          get16(connection, reply, 10));
    free(reply);
    free(error);
}

/* Select XKB StateNotify on the core keyboard and return the event base. */
static uint8_t negotiate_xkb_state_notify(xcb_connection_t *connection)
{
    static const char name[] = "XKEYBOARD";
    xcb_query_extension_cookie_t cookie =
        xcb_query_extension(connection, (uint16_t)strlen(name), name);
    xcb_query_extension_reply_t *extension =
        xcb_query_extension_reply(connection, cookie, NULL);
    CHECK(extension != NULL && extension->present,
          "XKEYBOARD is not present");
    xkb_extension.global_id = extension->major_opcode;
    uint8_t major = extension->major_opcode;
    uint8_t event_base = extension->first_event;
    free(extension);

    uint8_t use[8] = {0};
    use[0] = major;
    use[1] = 0;
    put16(connection, use, 4, 1);
    put16(connection, use, 6, 0);
    unsigned int sequence =
        send_extension(connection, &xkb_extension, 0, use, sizeof(use), 0);
    xcb_generic_error_t *error = NULL;
    uint8_t *reply = xcb_wait_for_reply(connection, sequence, &error);
    CHECK(reply != NULL && error == NULL && reply[0] == 1 && reply[1] == 1,
          "XKB UseExtension failed");
    free(reply);
    free(error);

    uint8_t select[20] = {0};
    select[0] = major;
    select[1] = 1;
    put16(connection, select, 4, 0x0100);
    put16(connection, select, 6, 4);
    put16(connection, select, 16, 0x3FFF);
    put16(connection, select, 18, 0x3FFF);
    send_extension(connection, &xkb_extension, 1, select, sizeof(select), 1);
    return event_base;
}

static void select_host_masks(xcb_connection_t *connection, xcb_window_t window,
                              const uint16_t *devices, size_t count,
                              uint32_t bits)
{
    CHECK(count <= 16, "too many selected devices: %zu", count);
    uint8_t request[12 + 16 * 8] = {0};
    request[0] = (uint8_t)xinput_extension.global_id;
    request[1] = 46;
    put32(connection, request, 4, window);
    put16(connection, request, 8, (uint16_t)count);
    for (size_t i = 0; i < count; i++) {
        size_t offset = 12 + i * 8;
        put16(connection, request, offset, devices[i]);
        put16(connection, request, offset + 2, 1);
        put32(connection, request, offset + 4, bits);
    }
    send_xinput(connection, (uint8_t)xinput_extension.global_id, 46, request,
                12 + (int)count * 8, 1);
}

static void select_host_buttons(xcb_connection_t *connection, xcb_window_t window)
{
    const uint16_t devices[] = {4};
    select_host_masks(connection, window, devices, 1, (1u << 4) | (1u << 5));
}

static void select_host_views(xcb_connection_t *connection, xcb_window_t window)
{
    const uint16_t devices[] = {4, 2};
    select_host_masks(connection, window, devices, 2, (1u << 4) | (1u << 5));
}

static void select_host_keys(xcb_connection_t *connection, xcb_window_t window)
{
    const uint16_t devices[] = {5, 3};
    select_host_masks(connection, window, devices, 2, (1u << 2) | (1u << 3));
}

static void deselect_host_device(xcb_connection_t *connection,
                                 xcb_window_t window, uint16_t device)
{
    uint8_t request[16] = {0};
    request[0] = (uint8_t)xinput_extension.global_id;
    request[1] = 46;
    put32(connection, request, 4, window);
    put16(connection, request, 8, 1);
    put16(connection, request, 12, device);
    put16(connection, request, 14, 0);
    send_xinput(connection, (uint8_t)xinput_extension.global_id, 46, request,
                sizeof(request), 1);
}

static uint8_t grab_master_device(xcb_connection_t *connection,
                                  xcb_window_t window, uint16_t device,
                                  uint8_t mode, uint8_t paired_mode,
                                  uint32_t mask)
{
    uint8_t request[28] = {0};
    request[0] = (uint8_t)xinput_extension.global_id;
    request[1] = 51;
    put32(connection, request, 4, window);
    put16(connection, request, 16, device);
    request[18] = mode;
    request[19] = paired_mode;
    put16(connection, request, 22, 1);
    put32(connection, request, 24, mask);
    unsigned int sequence = send_xinput(
        connection, (uint8_t)xinput_extension.global_id, 51, request,
        sizeof(request), 0);
    xcb_generic_error_t *error = NULL;
    uint8_t *reply = xcb_wait_for_reply(connection, sequence, &error);
    CHECK(reply != NULL && error == NULL, "XIGrabDevice failed: %u",
          error ? error->error_code : 0);
    uint8_t status = reply[8];
    free(reply);
    free(error);
    return status;
}

static void ungrab_master_device(xcb_connection_t *connection, uint16_t device)
{
    uint8_t request[12] = {0};
    request[0] = (uint8_t)xinput_extension.global_id;
    request[1] = 52;
    put16(connection, request, 8, device);
    send_xinput(connection, (uint8_t)xinput_extension.global_id, 52, request,
                sizeof(request), 1);
    sync_connection(connection);
}

static void allow_events_raw(xcb_connection_t *connection, uint16_t device,
                             uint8_t mode)
{
    uint8_t request[20] = {0};
    request[0] = (uint8_t)xinput_extension.global_id;
    request[1] = 53;
    put16(connection, request, 8, device);
    request[10] = mode;
    send_xinput(connection, (uint8_t)xinput_extension.global_id, 53, request,
                sizeof(request), 1);
    sync_connection(connection);
}

static uint8_t grab_master_pointer(xcb_connection_t *connection, xcb_window_t window)
{
    uint8_t request[28] = {0};
    request[0] = (uint8_t)xinput_extension.global_id;
    request[1] = 51;
    put32(connection, request, 4, window);
    put32(connection, request, 8, 0);
    put32(connection, request, 12, 0);
    put16(connection, request, 16, 2);
    request[18] = 1;
    request[19] = 1;
    request[20] = 0;
    put16(connection, request, 22, 1);
    put32(connection, request, 24, (1u << 4) | (1u << 5) | (1u << 6));
    unsigned int sequence = send_xinput(
        connection, (uint8_t)xinput_extension.global_id, 51, request,
        sizeof(request), 0);
    xcb_generic_error_t *error = NULL;
    uint8_t *reply = xcb_wait_for_reply(connection, sequence, &error);
    CHECK(reply != NULL && error == NULL, "XIGrabDevice failed: %u",
          error ? error->error_code : 0);
    uint8_t status = reply[8];
    free(reply);
    free(error);
    return status;
}

static void ungrab_master_pointer(xcb_connection_t *connection)
{
    uint8_t request[12] = {0};
    request[0] = (uint8_t)xinput_extension.global_id;
    request[1] = 52;
    put16(connection, request, 8, 2);
    send_xinput(connection, (uint8_t)xinput_extension.global_id, 52, request,
                sizeof(request), 1);
    xcb_flush(connection);
    sync_connection(connection);
}

static uint32_t expect_host_view(xcb_connection_t *connection,
                                 xcb_generic_event_t *event, uint16_t evtype,
                                 uint32_t time, uint16_t device,
                                 uint16_t source, uint32_t detail)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "host input event response type %u",
          (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == evtype, "host input event type %u != %u",
          get16(connection, bytes, 8), evtype);
    CHECK(get16(connection, bytes, 10) == device &&
              get16(connection, bytes, 56) == source,
          "host input device %u source %u", get16(connection, bytes, 10),
          get16(connection, bytes, 56));
    CHECK(get32(connection, bytes, 12) == time &&
              get32(connection, bytes, 16) == detail,
          "host input detail/time mismatch");
    uint32_t buttons = get32(connection, bytes, 84);
    free(event);
    return buttons;
}

/*
 * Buttons bitmap word of a host input device event.  The wire layout places the
 * buttons word after the fixed header; libxcb inserts the full sequence at
 * in-memory offset 32, so this reads wire offset 80 + 4.
 */
static uint32_t host_event_buttons(xcb_connection_t *connection,
                                   xcb_generic_event_t *event)
{
    const uint8_t *bytes = (const uint8_t *)event;
    return get32(connection, bytes, 84);
}

/* Current committed buttons bitmap of a device through XIQueryPointer. */
static uint32_t query_host_buttons(xcb_connection_t *connection,
                                   xcb_window_t window, uint16_t device)
{
    uint8_t request[12] = {0};
    request[0] = (uint8_t)xinput_extension.global_id;
    request[1] = 40;
    put32(connection, request, 4, window);
    put16(connection, request, 8, device);
    unsigned int sequence = send_xinput(connection,
                                        (uint8_t)xinput_extension.global_id, 40,
                                        request, sizeof(request), 0);
    xcb_generic_error_t *error = NULL;
    uint8_t *reply = xcb_wait_for_reply(connection, sequence, &error);
    CHECK(reply != NULL && error == NULL,
          "XIQueryPointer failed: window %u device %u reply %p error %u/%u",
          window, device, (void *)reply, error ? error->error_code : 0,
          error ? error->minor_code : 0);
    uint32_t buttons = get32(connection, reply, 56);
    free(reply);
    free(error);
    return buttons;
}

/* Current committed core pointer button/modifier mask. */
static uint16_t query_core_mask(xcb_connection_t *connection,
                                xcb_window_t window)
{
    xcb_query_pointer_cookie_t cookie = xcb_query_pointer(connection, window);
    xcb_query_pointer_reply_t *reply =
        xcb_query_pointer_reply(connection, cookie, NULL);
    CHECK(reply != NULL, "QueryPointer failed");
    uint16_t mask = reply->mask;
    free(reply);
    return mask;
}

/* Whether the committed core keyboard state has `keycode` pressed. */
static int query_core_key_down(xcb_connection_t *connection, uint8_t keycode)
{
    xcb_query_keymap_cookie_t cookie = xcb_query_keymap(connection);
    xcb_query_keymap_reply_t *reply =
        xcb_query_keymap_reply(connection, cookie, NULL);
    CHECK(reply != NULL, "QueryKeymap failed");
    int down =
        (reply->keys[keycode / 8] & (1u << (keycode % 8))) != 0;
    free(reply);
    return down;
}

/* XI2 DeviceChanged record: evtype 1, deviceid, time, classes, sourceid, reason. */
static void expect_device_changed(xcb_connection_t *connection,
                                  xcb_generic_event_t *event, uint16_t device,
                                  uint32_t time, uint16_t source, uint8_t reason)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "DeviceChanged response type %u",
          (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == 1, "DeviceChanged evtype %u",
          get16(connection, bytes, 8));
    CHECK(get16(connection, bytes, 10) == device &&
              get32(connection, bytes, 12) == time &&
              get16(connection, bytes, 18) == source &&
              bytes[20] == reason,
          "DeviceChanged device/time/source/reason mismatch");
    free(event);
}

/* XI2 HierarchyChanged record: evtype 11, flags, row count and rows. */
static void expect_hierarchy_row(xcb_connection_t *connection,
                                 xcb_generic_event_t *event, uint16_t device,
                                 uint8_t enabled, uint32_t flags)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "HierarchyChanged response type %u",
          (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == 11, "Hierarchy evtype %u",
          get16(connection, bytes, 8));
    size_t count = get16(connection, bytes, 20);
    CHECK(count == 1, "Hierarchy row count %zu", count);
    /* Wire offset 32 starts the row; libxcb's inserted full_sequence
     * shifts it to in-memory offset 36. */
    CHECK(get16(connection, bytes, 36) == device &&
              bytes[41] == enabled &&
              get32(connection, bytes, 44) == flags,
          "Hierarchy row device/enabled/flags mismatch");
    free(event);
}

/* Select DeviceChanged (evtype 1) on the master and Hierarchy on all devices. */
static void select_host_device_meta(xcb_connection_t *connection,
                                    xcb_window_t window, uint16_t master)
{
    const uint16_t devices[] = {master, 0};
    const uint32_t masks[] = {(1u << 1) | (1u << 4) | (1u << 5), 1u << 11};
    uint8_t request[28] = {0};
    request[0] = (uint8_t)xinput_extension.global_id;
    request[1] = 46;
    put32(connection, request, 4, window);
    put16(connection, request, 8, 2);
    for (size_t i = 0; i < 2; i++) {
        size_t offset = 12 + i * 8;
        put16(connection, request, offset, devices[i]);
        put16(connection, request, offset + 2, 1);
        put32(connection, request, offset + 4, masks[i]);
    }
    send_xinput(connection, (uint8_t)xinput_extension.global_id, 46, request,
                28, 1);
}

static void expect_host_button(xcb_connection_t *connection,
                              xcb_generic_event_t *event, uint16_t evtype,
                              uint32_t time)
{
    expect_host_view(connection, event, evtype, time, 4, 4, 1);
}

static void expect_host_key(xcb_connection_t *connection,
                            xcb_generic_event_t *event, uint16_t evtype,
                            uint32_t time, uint16_t device, uint32_t mods)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "host input key response type %u",
          (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == evtype, "host input key type %u != %u",
          get16(connection, bytes, 8), evtype);
    CHECK(get16(connection, bytes, 10) == device &&
              get16(connection, bytes, 56) == 5,
          "host input key device %u source %u", get16(connection, bytes, 10),
          get16(connection, bytes, 56));
    CHECK(get32(connection, bytes, 12) == time &&
              get32(connection, bytes, 16) == 50,
          "host input key detail/time mismatch");
    CHECK(get32(connection, bytes, 76) == mods,
          "host input key effective mods %u != %u",
          get32(connection, bytes, 76), mods);
    free(event);
}
static void expect_host_ownership(xcb_connection_t *connection,
                                  xcb_generic_event_t *event, uint16_t device,
                                  uint32_t time)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "ownership response type %u",
          (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == 21, "ownership evtype %u",
          get16(connection, bytes, 8));
    CHECK(get16(connection, bytes, 10) == device &&
              get32(connection, bytes, 12) == time,
          "ownership device/time mismatch");
    free(event);
}

static void expect_host_flags(xcb_connection_t *connection,
                              xcb_generic_event_t *event, uint16_t evtype,
                              uint32_t time, uint16_t device, uint16_t source,
                              uint32_t detail, uint32_t flags)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "host input event response type %u",
          (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == evtype, "host input event type %u != %u",
          get16(connection, bytes, 8), evtype);
    CHECK(get16(connection, bytes, 10) == device &&
              get16(connection, bytes, 56) == source,
          "host input device %u source %u", get16(connection, bytes, 10),
          get16(connection, bytes, 56));
    CHECK(get32(connection, bytes, 12) == time &&
              get32(connection, bytes, 16) == detail,
          "host input detail/time mismatch");
    CHECK(get32(connection, bytes, 60) == flags, "host input flags %u != %u",
          get32(connection, bytes, 60), flags);
    free(event);
}

static void expect_host_key_detail(xcb_connection_t *connection,
                                   xcb_generic_event_t *event,
                                   xcb_window_t target, uint16_t evtype,
                                   uint32_t time, uint16_t device, uint16_t source,
                                   uint32_t detail, uint8_t group)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "host input key response type %u",
          (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == evtype, "host input key type %u != %u",
          get16(connection, bytes, 8), evtype);
    CHECK(get16(connection, bytes, 10) == device &&
              get16(connection, bytes, 56) == source,
          "host input key device %u source %u", get16(connection, bytes, 10),
          get16(connection, bytes, 56));
    CHECK(get32(connection, bytes, 12) == time &&
              get32(connection, bytes, 16) == detail,
          "host input key detail/time mismatch");
    CHECK(get32(connection, bytes, 24) == target,
          "host input key target %u != %u", get32(connection, bytes, 24), target);
    CHECK(bytes[83] == group, "host input key group %u != %u", (unsigned)bytes[83],
          (unsigned)group);
    free(event);
}

static void expect_xkb_state_notify(xcb_connection_t *connection,
                                    xcb_generic_event_t *event,
                                    uint8_t event_base, uint32_t time,
                                    uint8_t mods, uint8_t group,
                                    uint16_t changed, uint8_t keycode,
                                    uint8_t event_type)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK(event != NULL, "no XKB StateNotify event");
    CHECK((event->response_type & 0x7f) == event_base &&
              bytes[1] == 2,
          "expected XKB StateNotify %u/2, got %u/%u", event_base,
          (unsigned)(event->response_type & 0x7f), bytes[1]);
    CHECK(get32(connection, bytes, 4) == time, "StateNotify time %u != %u",
          get32(connection, bytes, 4), time);
    CHECK(bytes[8] == 3 && bytes[9] == mods && bytes[13] == group,
          "StateNotify device/mods/group %u/%u/%u != 3/%u/%u", bytes[8],
          bytes[9], bytes[13], mods, group);
    CHECK(get16(connection, bytes, 26) == changed,
          "StateNotify changed %u != %u", get16(connection, bytes, 26),
          changed);
    CHECK(bytes[28] == keycode && bytes[29] == event_type,
          "StateNotify keycode/type %u/%u != %u/%u", bytes[28], bytes[29],
          keycode, event_type);
    free(event);
}

static void expect_core_key(xcb_generic_event_t *event, uint8_t type,
                            uint8_t keycode, xcb_window_t window,
                            uint32_t time, uint16_t state)
{
    CHECK(event != NULL, "no core key event");
    CHECK((event->response_type & 0x80) == 0, "unexpected SendEvent flag");
    CHECK((event->response_type & 0x7f) == type,
          "core key type %u != %u", (unsigned)(event->response_type & 0x7f),
          (unsigned)type);
    const xcb_key_press_event_t *key = (const xcb_key_press_event_t *)event;
    CHECK(key->detail == keycode, "core keycode %u != %u", key->detail, keycode);
    CHECK(key->event == window, "core key target %u != %u", key->event, window);
    CHECK(key->time == time, "core key time %u != %u", key->time, time);
    CHECK(key->state == state, "core key state %u != %u", key->state, state);
    CHECK(key->root_x == 10 && key->root_y == 10 && key->event_x == 10 &&
              key->event_y == 10,
          "core key coordinates %d/%d/%d/%d", key->root_x, key->root_y,
          key->event_x, key->event_y);
    free(event);
}

static void expect_host_motion_axis(xcb_connection_t *connection,
                                    xcb_generic_event_t *event, uint32_t time,
                                    uint16_t device, uint16_t source,
                                    uint32_t flags, uint32_t axis_bit,
                                    int32_t integral, uint32_t frac)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "motion response type %u", (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == 6, "motion evtype %u",
          get16(connection, bytes, 8));
    CHECK(get16(connection, bytes, 10) == device &&
              get16(connection, bytes, 56) == source &&
              get32(connection, bytes, 12) == time &&
              get32(connection, bytes, 16) == 0,
          "motion device/source/time/detail mismatch");
    CHECK(get32(connection, bytes, 60) == flags, "motion flags %u != %u",
          get32(connection, bytes, 60), flags);
    size_t buttons_len = get16(connection, bytes, 52);
    size_t mask_len = get16(connection, bytes, 54);
    CHECK(mask_len >= 1, "motion valuator mask length %zu", mask_len);
    size_t mask_offset = 84 + buttons_len * 4;
    CHECK(get32(connection, bytes, mask_offset) == axis_bit,
          "motion axis mask %u != %u", get32(connection, bytes, mask_offset),
          axis_bit);
    size_t axes_offset = mask_offset + mask_len * 4;
    CHECK((int32_t)get32(connection, bytes, axes_offset) == integral &&
              get32(connection, bytes, axes_offset + 4) == frac,
          "motion axis value %d/%u != %d/%u",
          (int32_t)get32(connection, bytes, axes_offset),
          get32(connection, bytes, axes_offset + 4), integral, frac);
    free(event);
}

static void expect_host_motion_coords(xcb_connection_t *connection,
                                      xcb_generic_event_t *event, uint32_t time,
                                      uint16_t device, uint16_t source,
                                      int32_t root_x, int32_t root_y)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "motion response type %u", (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == 6 && get16(connection, bytes, 10) == device &&
              get16(connection, bytes, 56) == source &&
              get32(connection, bytes, 12) == time &&
              get32(connection, bytes, 16) == 0 &&
              get32(connection, bytes, 60) == 0,
          "motion device/source/time/flags mismatch");
    CHECK((int32_t)get32(connection, bytes, 36) == (root_x << 16) &&
              (int32_t)get32(connection, bytes, 40) == (root_y << 16),
          "motion root coordinates %d/%d != %d/%d",
          (int32_t)get32(connection, bytes, 36),
          (int32_t)get32(connection, bytes, 40), root_x << 16, root_y << 16);
    free(event);
}

static void expect_host_grab_motion(xcb_connection_t *connection,
                                    xcb_generic_event_t *event, uint32_t time,
                                    xcb_window_t window, int32_t root_x,
                                    int32_t root_y)
{
    const uint8_t *bytes = (const uint8_t *)event;
    CHECK((event->response_type & 0x7f) == 35,
          "grab motion response type %u",
          (unsigned)(event->response_type & 0x7f));
    CHECK(get16(connection, bytes, 8) == 6 && get16(connection, bytes, 10) == 2 &&
              get16(connection, bytes, 56) == 4 &&
              get32(connection, bytes, 12) == time &&
              get32(connection, bytes, 16) == 0 &&
              get32(connection, bytes, 24) == window &&
              get32(connection, bytes, 60) == 0,
          "grab motion device/source/window/time mismatch");
    CHECK((int32_t)get32(connection, bytes, 36) == (root_x << 16) &&
              (int32_t)get32(connection, bytes, 40) == (root_y << 16),
          "grab motion coordinates %d/%d != %d/%d",
          (int32_t)get32(connection, bytes, 36),
          (int32_t)get32(connection, bytes, 40), root_x << 16, root_y << 16);
    free(event);
}

static void expect_paired_scroll(xcb_connection_t *connection, uint32_t time,
                                 uint16_t device, uint16_t source,
                                 int32_t integral, int32_t ticks)
{
    xcb_generic_event_t *event = next_event(connection);
    expect_host_motion_axis(connection, event, time, device, source, 0,
                            1u << 2, integral, 0);
    for (int i = 0; i < ticks * 2; i++) {
        event = next_event(connection);
        expect_host_flags(connection, event, i % 2 == 0 ? 4 : 5, time,
                          device, source, 5, 1u << 16);
    }
}

static xcb_window_t create_window(xcb_connection_t *connection,
                                  xcb_screen_t *screen,
                                  int16_t x,
                                  int16_t y,
                                  int mapped,
                                  uint32_t event_mask)
{
    xcb_window_t window = xcb_generate_id(connection);
    uint32_t values[] = {
        1,
        event_mask,
    };
    xcb_void_cookie_t create = xcb_create_window_checked(
        connection,
        XCB_COPY_FROM_PARENT,
        window,
        screen->root,
        (int16_t)x,
        (int16_t)y,
        80,
        80,
        0,
        XCB_WINDOW_CLASS_INPUT_OUTPUT,
        screen->root_visual,
        XCB_CW_OVERRIDE_REDIRECT | XCB_CW_EVENT_MASK,
        values);
    xcb_generic_error_t *error = xcb_request_check(connection, create);
    CHECK(error == NULL, "CreateWindow failed: %u", error ? error->error_code : 0);
    free(error);
    if (mapped) {
        xcb_void_cookie_t map = xcb_map_window_checked(connection, window);
        error = xcb_request_check(connection, map);
        CHECK(error == NULL, "MapWindow failed: %u", error ? error->error_code : 0);
        free(error);
    }
    return window;
}

static void set_focus(xcb_connection_t *connection, xcb_window_t window)
{
    xcb_void_cookie_t focus = xcb_set_input_focus_checked(
        connection, XCB_INPUT_FOCUS_POINTER_ROOT, window, XCB_CURRENT_TIME);
    xcb_generic_error_t *error = xcb_request_check(connection, focus);
    CHECK(error == NULL, "SetInputFocus failed: %u", error ? error->error_code : 0);
    free(error);
}

static void expect_key(xcb_generic_event_t *event, uint8_t type,
                       xcb_window_t window, uint16_t time)
{
    CHECK(event != NULL, "no key event");
    CHECK((event->response_type & 0x80) == 0, "unexpected SendEvent flag");
    uint8_t response = (uint8_t)(event->response_type & 0x7f);
    CHECK(response == type, "event type %u != %u", response, type);
    const xcb_key_press_event_t *key = (const xcb_key_press_event_t *)event;
    CHECK(key->detail == 38, "keycode %u != 38", key->detail);
    CHECK(key->event == window, "key target %u != %u", key->event, window);
    CHECK(key->time == time, "key time %u != %u", key->time, time);
}

static void expect_button(xcb_generic_event_t *event, uint8_t type,
                          xcb_window_t window, uint16_t time)
{
    CHECK(event != NULL, "no button event");
    CHECK((event->response_type & 0x80) == 0, "unexpected SendEvent flag");
    uint8_t response = (uint8_t)(event->response_type & 0x7f);
    CHECK(response == type, "event type %u != %u", response, type);
    const xcb_button_press_event_t *button =
        (const xcb_button_press_event_t *)event;
    CHECK(button->detail == 1, "button %u != 1", button->detail);
    CHECK(button->event == window, "button target %u != %u", button->event,
          window);
    CHECK(button->time == time, "button time %u != %u", button->time, time);
}

static xcb_connection_t *connect_client(xcb_screen_t **screen_out)
{
    static const char cookie[] = "pairing-cookie";
    xcb_auth_info_t auth = {
        .namelen = (int)strlen("MIT-MAGIC-COOKIE-1"),
        .name = "MIT-MAGIC-COOKIE-1",
        .datalen = (int)strlen(cookie),
        .data = cookie,
    };
    xcb_connection_t *connection = xcb_connect_to_fd(0, &auth);
    CHECK(connection != NULL, "xcb_connect_to_fd");
    CHECK(xcb_connection_has_error(connection) == 0, "XCB setup failed");
    const xcb_setup_t *setup = xcb_get_setup(connection);
    xcb_screen_iterator_t screens = xcb_setup_roots_iterator(setup);
    CHECK(screens.rem > 0, "no screen");
    *screen_out = screens.data;
    return connection;
}

int main(int argc, char **argv)
{
    CHECK(argc == 2, "usage: xcb_pairing_client <mode>");
    const char *mode = argv[1];
    xcb_screen_t *screen = NULL;
    xcb_connection_t *connection = connect_client(&screen);

    if (strcmp(mode, "key_paired") == 0) {
        xcb_window_t window = create_window(
            connection, screen, 10, 10, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        set_focus(connection, window);
        xcb_flush(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_key(event, XCB_KEY_PRESS, window, 10);
        free(event);
        signal_byte('P');

        event = next_event(connection);
        expect_key(event, XCB_KEY_RELEASE, window, 20);
        free(event);
        expect_no_event(connection);
        signal_byte('D');
    } else if (strcmp(mode, "button_paired_a") == 0) {
        xcb_window_t window = create_window(
            connection, screen, 10, 10, 1,
            XCB_EVENT_MASK_BUTTON_PRESS | XCB_EVENT_MASK_BUTTON_RELEASE);
        xcb_flush(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_button(event, XCB_BUTTON_PRESS, window, 10);
        CHECK(((xcb_button_press_event_t *)event)->state == 0,
              "tracked press carried the pressed button bit");
        CHECK((query_core_mask(connection, window) & (1u << 8)) != 0,
              "tracked press did not commit the button");
        free(event);
        signal_byte('P');

        event = next_event(connection);
        expect_button(event, XCB_BUTTON_RELEASE, window, 20);
        CHECK(((xcb_button_press_event_t *)event)->state == (1u << 8),
              "tracked release lost the released button bit");
        CHECK((query_core_mask(connection, window) & (1u << 8)) == 0,
              "tracked release kept the button committed");
        free(event);
        expect_no_event(connection);
        signal_byte('D');
    } else if (strcmp(mode, "button_cover_b") == 0) {
        xcb_window_t window = create_window(
            connection, screen, 10, 10, 0,
            XCB_EVENT_MASK_BUTTON_PRESS | XCB_EVENT_MASK_BUTTON_RELEASE);
        xcb_flush(connection);
        signal_byte('R');

        wait_command('M');
        xcb_void_cookie_t map = xcb_map_window_checked(connection, window);
        xcb_generic_error_t *error = xcb_request_check(connection, map);
        CHECK(error == NULL, "MapWindow failed: %u", error ? error->error_code : 0);
        free(error);
        sync_connection(connection);
        signal_byte('m');

        wait_command('V');
        expect_no_event(connection);
        signal_byte('v');
    } else if (strcmp(mode, "key_focus_b") == 0) {
        xcb_window_t window = create_window(
            connection, screen, 100, 10, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        xcb_flush(connection);
        signal_byte('R');

        wait_command('F');
        set_focus(connection, window);
        sync_connection(connection);
        signal_byte('f');

        wait_command('V');
        expect_no_event(connection);
        signal_byte('v');
    } else if (strcmp(mode, "key_unmap_remap_a") == 0) {
        xcb_window_t window = create_window(
            connection, screen, 10, 10, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        set_focus(connection, window);
        xcb_flush(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_key(event, XCB_KEY_PRESS, window, 10);
        free(event);
        signal_byte('P');

        wait_command('U');
        xcb_void_cookie_t unmap = xcb_unmap_window_checked(connection, window);
        xcb_generic_error_t *error = xcb_request_check(connection, unmap);
        CHECK(error == NULL, "UnmapWindow failed: %u", error ? error->error_code : 0);
        free(error);
        sync_connection(connection);
        signal_byte('u');

        wait_command('M');
        xcb_void_cookie_t map = xcb_map_window_checked(connection, window);
        error = xcb_request_check(connection, map);
        CHECK(error == NULL, "MapWindow failed: %u", error ? error->error_code : 0);
        free(error);
        sync_connection(connection);
        signal_byte('m');

        wait_command('V');
        expect_no_event(connection);
        signal_byte('v');
    } else if (strcmp(mode, "key_cancel_a") == 0) {
        xcb_window_t window = create_window(
            connection, screen, 10, 10, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        set_focus(connection, window);
        xcb_flush(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_key(event, XCB_KEY_PRESS, window, 10);
        free(event);
        signal_byte('P');

        wait_command('V');
        expect_no_event(connection);
        signal_byte('v');
    } else if (strcmp(mode, "tracked_key_state") == 0) {
        uint8_t xkb_base = negotiate_xkb_state_notify(connection);
        xcb_window_t window = create_window(
            connection, screen, 0, 0, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        set_focus(connection, window);
        sync_connection(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_core_key(event, XCB_KEY_PRESS, 50, window, 10, 0);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                10, 1, 0, 0x1F03, 50, 2);
        CHECK(query_core_key_down(connection, 50),
              "tracked shift press did not commit the key");
        signal_byte('P');

        event = next_event(connection);
        expect_core_key(event, XCB_KEY_RELEASE, 50, window, 20, 1);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                20, 0, 0, 0x1F03, 50, 3);
        CHECK(!query_core_key_down(connection, 50),
              "tracked shift release kept the key committed");
        expect_no_event(connection);
        signal_byte('D');
    } else if (strcmp(mode, "old_entry_button_state") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t window = create_window(
            connection, screen, 0, 0, 1,
            XCB_EVENT_MASK_BUTTON_PRESS | XCB_EVENT_MASK_BUTTON_RELEASE);
        const uint16_t devices[] = {2};
        select_host_masks(connection, window, devices, 1,
                          (1u << 4) | (1u << 5));
        sync_connection(connection);
        signal_byte('R');

        /* Ordinary old-entry press: the XI2 master view and core event both
         * carry the state before the button is committed. */
        xcb_generic_event_t *event = next_event(connection);
        CHECK(expect_host_view(connection, event, 4, 10, 2, 2, 1) == 0,
              "old-entry press carried the pressed button bit");
        event = next_event(connection);
        expect_button(event, XCB_BUTTON_PRESS, window, 10);
        CHECK(((xcb_button_press_event_t *)event)->state == 0,
              "old-entry core press carried the pressed button bit");
        free(event);
        expect_no_event(connection);
        CHECK((query_core_mask(connection, window) & (1u << 8)) != 0,
              "old-entry press did not commit the core button");
        CHECK(query_host_buttons(connection, window, 2) == (1u << 1),
              "old-entry press did not commit the XI2 button: %u",
              query_host_buttons(connection, window, 2));
        signal_byte('P');

        /* The pairing implicit grab routes the ordinary release through the
         * core view; it still carries the released bit before commit. */
        event = next_event(connection);
        expect_button(event, XCB_BUTTON_RELEASE, window, 20);
        CHECK(((xcb_button_release_event_t *)event)->state == (1u << 8),
              "old-entry core release lost the released button bit");
        free(event);
        expect_no_event(connection);
        CHECK((query_core_mask(connection, window) & (1u << 8)) == 0,
              "old-entry release kept the core button committed");
        CHECK(query_host_buttons(connection, window, 2) == 0,
              "old-entry release kept the XI2 button committed");
        signal_byte('R');

        /* Tracked old-entry press and paired release follow the same rule. */
        event = next_event(connection);
        CHECK(expect_host_view(connection, event, 4, 30, 2, 2, 1) == 0,
              "tracked host input press carried the pressed button bit");
        event = next_event(connection);
        expect_button(event, XCB_BUTTON_PRESS, window, 30);
        CHECK(((xcb_button_press_event_t *)event)->state == 0,
              "tracked host input core press carried the pressed button bit");
        free(event);
        expect_no_event(connection);
        CHECK((query_core_mask(connection, window) & (1u << 8)) != 0,
              "tracked host input press did not commit the core button");
        CHECK(query_host_buttons(connection, window, 2) == (1u << 1),
              "tracked host input press did not commit the XI2 button");
        signal_byte('T');

        event = next_event(connection);
        CHECK(expect_host_view(connection, event, 5, 40, 2, 2, 1) == (1u << 1),
              "tracked host input release lost the released button bit");
        event = next_event(connection);
        expect_button(event, XCB_BUTTON_RELEASE, window, 40);
        CHECK(((xcb_button_release_event_t *)event)->state == (1u << 8),
              "tracked host input core release lost the released button bit");
        free(event);
        expect_no_event(connection);
        CHECK((query_core_mask(connection, window) & (1u << 8)) == 0,
              "tracked host input release kept the core button committed");
        CHECK(query_host_buttons(connection, window, 2) == 0,
              "tracked host input release kept the XI2 button committed");
        signal_byte('D');
    } else if (strcmp(mode, "host_input_cooked") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t window = create_window(connection, screen, 0, 0, 1, 0);
        select_host_views(connection, window);
        sync_connection(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        /* The press event must carry the buttons state before the press. */
        CHECK(expect_host_view(connection, event, 4, 10, 4, 4, 1) == 0,
              "cooked press carried the pressed button bit");
        event = next_event(connection);
        CHECK(expect_host_view(connection, event, 4, 10, 2, 4, 1) == 0,
              "cooked master press carried the pressed button bit");
        expect_no_event(connection);
        CHECK(query_host_buttons(connection, window, 2) == (1u << 1),
              "cooked pressed button not committed: %u",
              query_host_buttons(connection, window, 2));
        signal_byte('P');

        event = next_event(connection);
        /* The release event must still carry the button that is released. */
        CHECK(expect_host_view(connection, event, 5, 20, 4, 4, 1) == (1u << 1),
              "cooked release lost the released button bit");
        event = next_event(connection);
        CHECK(expect_host_view(connection, event, 5, 20, 2, 4, 1) == (1u << 1),
              "cooked master release lost the released button bit");
        expect_no_event(connection);
        CHECK(query_host_buttons(connection, window, 2) == 0,
              "cooked released button still committed: %u",
              query_host_buttons(connection, window, 2));
        signal_byte('D');
    } else if (strcmp(mode, "host_input_revoke") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t window = create_window(connection, screen, 0, 0, 1, 0);
        select_host_buttons(connection, window);
        sync_connection(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_host_button(connection, event, 4, 10);
        signal_byte('P');

        event = next_event(connection);
        expect_host_button(connection, event, 5, 30);
        expect_no_event(connection);
        signal_byte('D');
    } else if (strcmp(mode, "host_input_key_state") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t window = create_window(connection, screen, 0, 0, 1, 0);
        select_host_keys(connection, window);
        set_focus(connection, window);
        sync_connection(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_host_key(connection, event, 2, 30, 5, 0);
        event = next_event(connection);
        expect_host_key(connection, event, 2, 30, 3, 0);
        expect_no_event(connection);
        signal_byte('P');

        event = next_event(connection);
        expect_host_key(connection, event, 3, 40, 5, 1);
        event = next_event(connection);
        expect_host_key(connection, event, 3, 40, 3, 1);
        expect_no_event(connection);
        signal_byte('D');
    } else if (strcmp(mode, "host_input_grab_a") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t window = create_window(connection, screen, 0, 0, 1, 0);
        uint8_t status = grab_master_pointer(connection, window);
        CHECK(status == 0, "first master grab status %u", (unsigned)status);
        sync_connection(connection);
        signal_byte('A');

        xcb_generic_event_t *event = next_event(connection);
        expect_host_grab_motion(connection, event, 50, window, 30, 40);
        expect_no_event(connection);
        signal_byte('P');

        wait_command('U');
        ungrab_master_pointer(connection);
        signal_byte('U');
        wait_command('V');
        expect_no_event(connection);
        signal_byte('V');
    } else if (strcmp(mode, "host_input_grab_b") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t window = create_window(connection, screen, 0, 0, 1, 0);
        uint8_t status = grab_master_pointer(connection, window);
        CHECK(status == 1, "second master grab status %u != AlreadyGrabbed",
              (unsigned)status);
        sync_connection(connection);
        signal_byte('C');

        wait_command('N');
        expect_no_event(connection);
        signal_byte('N');

        wait_command('G');
        status = grab_master_pointer(connection, window);
        CHECK(status == 0, "master grab retry status %u", (unsigned)status);
        sync_connection(connection);
        signal_byte('G');

        xcb_generic_event_t *event = next_event(connection);
        expect_host_grab_motion(connection, event, 60, window, 70, 80);
        expect_no_event(connection);
        signal_byte('Q');
    } else if (strcmp(mode, "host_input_revoke_preserve") == 0) {
        negotiate_xi2_2_3(connection);
        uint8_t xkb_base = negotiate_xkb_state_notify(connection);
        xcb_window_t window = create_window(connection, screen, 0, 0, 1, 0);
        const uint16_t button[] = {4};
        const uint16_t key[] = {5};
        const uint16_t touch[] = {6};
        select_host_masks(connection, window, button, 1, (1u << 4) | (1u << 5));
        select_host_masks(connection, window, key, 1, (1u << 2) | (1u << 3));
        select_host_masks(connection, window, touch, 1,
                          (1u << 18) | (1u << 19) | (1u << 20) | (1u << 21));
        /* DeviceChanged and HierarchyChanged are delivered to root
         * selections, not to the focused client window. */
        select_host_device_meta(connection, screen->root, 2);
        set_focus(connection, window);
        sync_connection(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_host_key(connection, event, 2, 10, 5, 0);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                10, 1, 0, 0x1F03, 50, 2);
        signal_byte('P');
        /* The first pointer input binds the master source before the press
         * views. */
        expect_device_changed(connection, next_event(connection), 2, 20, 4, 1);
        event = next_event(connection);
        expect_host_view(connection, event, 4, 20, 4, 4, 1);
        event = next_event(connection);
        expect_host_view(connection, event, 4, 20, 2, 4, 1);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                20, 1, 0, 1u << 13, 1, 4);
        signal_byte('Q');
        event = next_event(connection);
        expect_host_view(connection, event, 5, 30, 4, 4, 1);
        event = next_event(connection);
        expect_host_view(connection, event, 5, 30, 2, 4, 1);
        event = next_event(connection);
        expect_xkb_state_notify(connection, event, xkb_base, 30, 1, 0,
                               1u << 13, 0, 0);
        event = next_event(connection);
        expect_device_changed(connection, event, 2, 30, 2, 2);
        event = next_event(connection);
        expect_hierarchy_row(connection, event, 4, 0, 168);
        event = next_event(connection);
        expect_host_key(connection, event, 3, 35, 5, 1);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                35, 0, 0, 0x1F03, 50, 3);
        expect_no_event(connection);
        signal_byte('D');

        event = next_event(connection);
        expect_host_flags(connection, event, 18, 40, 6, 6, 1, 0);
        event = next_event(connection);
        expect_host_ownership(connection, event, 6, 40);
        expect_no_event(connection);
        signal_byte('T');

        event = next_event(connection);
        expect_host_flags(connection, event, 20, 50, 6, 6, 1, 0);
        event = next_event(connection);
        expect_hierarchy_row(connection, event, 6, 0, 168);
        expect_no_event(connection);
        signal_byte('D');
    } else if (strcmp(mode, "host_input_scroll_touch") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t window = create_window(connection, screen, 0, 0, 1, 0);
        const uint16_t pointer[] = {4};
        const uint16_t touch[] = {6};
        select_host_masks(connection, window, pointer, 1,
                          (1u << 4) | (1u << 5) | (1u << 6));
        select_host_masks(connection, window, touch, 1,
                          (1u << 18) | (1u << 19) | (1u << 20) | (1u << 21));
        sync_connection(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_host_motion_axis(connection, event, 30, 4, 4, 0, 1u << 2, 2, 0x80000000u);
        for (int i = 0; i < 4; i++) {
            event = next_event(connection);
            expect_host_flags(connection, event, i % 2 == 0 ? 4 : 5, 30, 4, 4, 5, 1u << 16);
            /* Derived scroll presses emit before committing the button bit;
             * releases still carry the bit they release. */
            CHECK(host_event_buttons(connection, event) ==
                      (i % 2 == 0 ? 0 : 1u << 5),
                  "derived scroll event %d buttons %u", i,
                  host_event_buttons(connection, event));
        }
        expect_no_event(connection);
        CHECK(query_host_buttons(connection, window, 2) == 0,
              "derived scroll left a committed button");
        signal_byte('1');

        event = next_event(connection);
        expect_host_motion_axis(connection, event, 31, 4, 4, 0, 1u << 2, 3, 0);
        event = next_event(connection);
        expect_host_flags(connection, event, 4, 31, 4, 4, 5, 1u << 16);
        CHECK(host_event_buttons(connection, event) == 0,
              "derived scroll press carried the pressed button bit");
        event = next_event(connection);
        expect_host_flags(connection, event, 5, 31, 4, 4, 5, 1u << 16);
        CHECK(host_event_buttons(connection, event) == (1u << 5),
              "derived scroll release lost the released button bit");
        expect_no_event(connection);
        CHECK(query_host_buttons(connection, window, 2) == 0,
              "derived scroll release stayed committed");
        signal_byte('2');

        event = next_event(connection);
        expect_host_flags(connection, event, 4, 35, 4, 4, 5, 0);
        CHECK(host_event_buttons(connection, event) == 0,
              "cooked button press carried the pressed button bit");
        event = next_event(connection);
        expect_host_motion_axis(connection, event, 35, 4, 4, 1u << 16, 1u << 2, 4, 0);
        expect_no_event(connection);
        CHECK(query_host_buttons(connection, window, 2) == (1u << 5),
              "cooked button press was not committed");
        signal_byte('3');

        event = next_event(connection);
        expect_host_flags(connection, event, 5, 36, 4, 4, 5, 0);
        CHECK(host_event_buttons(connection, event) == (1u << 5),
              "cooked button release lost the released button bit");
        expect_no_event(connection);
        CHECK(query_host_buttons(connection, window, 2) == 0,
              "cooked button release stayed committed");
        signal_byte('4');

        event = next_event(connection);
        expect_host_flags(connection, event, 18, 40, 6, 6, 1, 0);
        event = next_event(connection);
        expect_host_ownership(connection, event, 6, 40);
        signal_byte('T');

        event = next_event(connection);
        expect_host_flags(connection, event, 20, 41, 6, 6, 1, 0);
        expect_no_event(connection);
        signal_byte('D');
    } else if (strcmp(mode, "host_input_paired_a") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t root = screen->root;
        const uint16_t keys[] = {5};
        const uint16_t pointer[] = {4};
        const uint16_t touch[] = {6};
        select_host_masks(connection, root, keys, 1, (1u << 2) | (1u << 3));
        select_host_masks(connection, root, pointer, 1,
                          (1u << 4) | (1u << 5) | (1u << 6));
        select_host_masks(connection, root, touch, 1,
                          (1u << 18) | (1u << 19) | (1u << 20) | (1u << 21));
        sync_connection(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_host_key_detail(connection, event, root, 2, 10, 5, 5, 38, 0);
        signal_byte('P');

        // Established before the successful outcome: locked group 1, scroll
        // accumulation 2, and live touch 1.
        expect_paired_scroll(connection, 13, 4, 4, 2, 2);
        event = next_event(connection);
        expect_host_flags(connection, event, 18, 14, 6, 6, 1, 0);
        event = next_event(connection);
        expect_host_ownership(connection, event, 6, 14);

        // The successful release preserves the queued scroll (3 = 2 + 1)
        // and touch update on the pre-existing sequence.
        event = next_event(connection);
        expect_host_key_detail(connection, event, root, 3, 40, 5, 5, 38, 1);
        expect_paired_scroll(connection, 15, 4, 4, 3, 1);
        event = next_event(connection);
        expect_host_flags(connection, event, 19, 16, 6, 6, 1, 0);
        expect_no_event(connection);
        signal_byte('D');

        // Group 1 survived the successful paired release.
        event = next_event(connection);
        expect_host_key_detail(connection, event, root, 2, 50, 5, 5, 37, 1);
        signal_byte('P');

        // Cancel preserves the records queued before finish: scroll adds 2 to
        // the preserved 3, and touch update still reaches the same touch.
        expect_paired_scroll(connection, 55, 4, 4, 5, 2);
        event = next_event(connection);
        expect_host_flags(connection, event, 19, 56, 6, 6, 1, 0);
        expect_no_event(connection);
        signal_byte('V');

        // Verification probes only: no new group, scroll value or touch.
        event = next_event(connection);
        expect_host_key_detail(connection, event, root, 2, 71, 5, 5, 40, 1);
        event = next_event(connection);
        expect_host_key_detail(connection, event, root, 3, 72, 5, 5, 40, 1);
        event = next_event(connection);
        expect_host_flags(connection, event, 20, 75, 6, 6, 1, 0);
        expect_no_event(connection);
        signal_byte('N');
    } else if (strcmp(mode, "host_input_paired_b") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t root = screen->root;
        const uint16_t keys[] = {3};
        const uint16_t pointer[] = {2};
        select_host_masks(connection, root, keys, 1, (1u << 2) | (1u << 3));
        select_host_masks(connection, root, pointer, 1,
                          (1u << 4) | (1u << 5) | (1u << 6));
        sync_connection(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_host_key_detail(connection, event, root, 2, 10, 3, 5, 38, 0);
        signal_byte('P');

        // Same state viewed through the master pointer/keyboard.
        expect_paired_scroll(connection, 13, 2, 4, 2, 2);
        event = next_event(connection);
        expect_host_key_detail(connection, event, root, 3, 40, 3, 5, 38, 1);
        expect_paired_scroll(connection, 15, 2, 4, 3, 1);
        expect_no_event(connection);
        signal_byte('D');

        event = next_event(connection);
        expect_host_key_detail(connection, event, root, 2, 50, 3, 5, 37, 1);
        signal_byte('P');

        wait_command('Q');
        xcb_disconnect(connection);
        return 0;
    } else if (strcmp(mode, "host_input_deactivate") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t window = create_window(connection, screen, 0, 0, 1, 0);
        const uint16_t master[] = {2};
        select_host_masks(connection, window, master, 1, (1u << 4) | (1u << 5));
        sync_connection(connection);
        signal_byte('R');

        xcb_generic_event_t *event = next_event(connection);
        expect_host_view(connection, event, 4, 10, 2, 4, 1);
        signal_byte('P');

        event = next_event(connection);
        expect_host_view(connection, event, 5, 20, 2, 4, 1);
        expect_no_event(connection);
        signal_byte('D');

        event = next_event(connection);
        expect_host_view(connection, event, 4, 40, 2, 2, 1);
        expect_no_event(connection);
        signal_byte('N');
    } else if (strcmp(mode, "host_input_new_focus_b") == 0) {
        xcb_window_t window = create_window(
            connection, screen, 120, 0, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        xcb_flush(connection);
        signal_byte('R');

        wait_command('F');
        set_focus(connection, window);
        sync_connection(connection);
        signal_byte('f');

        wait_command('V');
        expect_no_event(connection);
        signal_byte('v');
    } else if (strcmp(mode, "host_input_paired_select") == 0) {
        negotiate_xi2_2_3(connection);
        uint8_t xkb_base = negotiate_xkb_state_notify(connection);
        xcb_window_t w = create_window(
            connection, screen, 0, 0, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        set_focus(connection, w);
        const uint16_t keyboard[] = {5, 3};
        select_host_masks(connection, w, keyboard, 2,
                          (1u << 2) | (1u << 3));
        const uint16_t pointer[] = {4, 2};
        select_host_masks(connection, w, pointer, 2,
                          (1u << 4) | (1u << 5) | (1u << 6));
        const uint16_t touch[] = {6};
        select_host_masks(connection, w, touch, 1,
                          (1u << 18) | (1u << 19) | (1u << 20) | (1u << 21));
        sync_connection(connection);
        signal_byte('R');

        /* Phase 1: slave + master XI2 + core, mode 1 success. */
        wait_command('P');
        expect_host_key_detail(connection, next_event(connection), w, 2, 10, 5, 5,
                               50, 0);
        expect_host_key_detail(connection, next_event(connection), w, 2, 10, 3, 5,
                               50, 0);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                10, 1, 0, 0x1F03, 50, 2);
        expect_no_event(connection);
        signal_byte('P');

        wait_command('G');
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                12, 1, 1, 0x0090, 0, 0);
        expect_no_event(connection);
        signal_byte('G');

        wait_command('S');
        expect_host_motion_axis(connection, next_event(connection), 13, 4, 4,
                                0, 1u << 2, -1, 0x80000000u);
        expect_host_motion_axis(connection, next_event(connection), 13, 2, 4,
                                0, 1u << 2, -1, 0x80000000u);
        expect_no_event(connection);
        signal_byte('S');

        wait_command('B');
        expect_host_flags(connection, next_event(connection), 18, 14, 6, 6, 1,
                          0);
        expect_host_ownership(connection, next_event(connection), 6, 14);
        expect_no_event(connection);
        signal_byte('B');

        wait_command('D');
        expect_host_key_detail(connection, next_event(connection), w, 3, 40, 5, 5,
                               50, 1);
        expect_host_key_detail(connection, next_event(connection), w, 3, 40, 3, 5,
                               50, 1);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                40, 0, 1, 0x1F03, 50, 3);
        expect_host_motion_axis(connection, next_event(connection), 15, 4, 4,
                                0, 1u << 2, 0, 0x80000000u);
        expect_host_motion_axis(connection, next_event(connection), 15, 2, 4,
                                0, 1u << 2, 0, 0x80000000u);
        expect_host_flags(connection, next_event(connection), 19, 16, 6, 6, 1,
                          0);
        expect_no_event(connection);
        signal_byte('D');

        /* Phase 2: mode 2 cancel with a fresh horizontal scroll and touch. */
        wait_command('F');
        set_focus(connection, w);
        sync_connection(connection);
        signal_byte('f');

        wait_command('P');
        expect_host_key_detail(connection, next_event(connection), w, 2, 50, 5, 5,
                               50, 1);
        expect_host_key_detail(connection, next_event(connection), w, 2, 50, 3, 5,
                               50, 1);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                50, 1, 1, 0x1F03, 50, 2);
        expect_no_event(connection);
        signal_byte('P');

        wait_command('S');
        expect_host_motion_axis(connection, next_event(connection), 53, 4, 4,
                                0, 1u << 3, -1, 0x80000000u);
        expect_host_motion_axis(connection, next_event(connection), 53, 2, 4,
                                0, 1u << 3, -1, 0x80000000u);
        expect_no_event(connection);
        signal_byte('S');

        wait_command('B');
        expect_host_flags(connection, next_event(connection), 18, 54, 6, 6, 2,
                          0);
        expect_host_ownership(connection, next_event(connection), 6, 54);
        expect_no_event(connection);
        signal_byte('B');

        wait_command('D');
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                60, 0, 1, 0x1F03, 0, 0);
        expect_host_motion_axis(connection, next_event(connection), 55, 4, 4,
                                0, 1u << 3, 0, 0x80000000u);
        expect_host_motion_axis(connection, next_event(connection), 55, 2, 4,
                                0, 1u << 3, 0, 0x80000000u);
        expect_host_flags(connection, next_event(connection), 19, 56, 6, 6, 2,
                          0);
        expect_no_event(connection);
        signal_byte('D');

        /* Phase 3: remove the master XI2 selection, leaving slave + core. */
        wait_command('M');
        deselect_host_device(connection, w, 3);
        sync_connection(connection);
        signal_byte('m');

        wait_command('P');
        expect_host_key_detail(connection, next_event(connection), w, 2, 70, 5, 5,
                               50, 1);
        expect_core_key(next_event(connection), XCB_KEY_PRESS, 50, w, 70, 0);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                70, 1, 1, 0x1F03, 50, 2);
        expect_no_event(connection);
        signal_byte('P');

        wait_command('D');
        expect_host_key_detail(connection, next_event(connection), w, 3, 80, 5, 5,
                               50, 1);
        expect_core_key(next_event(connection), XCB_KEY_RELEASE, 50, w, 80, 1);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                80, 0, 1, 0x1F03, 50, 3);
        expect_no_event(connection);
        signal_byte('D');

        /* Phase 4: an invalidated view cancels with zero releases. */
        wait_command('I');
        xcb_window_t invalid = create_window(
            connection, screen, 200, 0, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        set_focus(connection, invalid);
        select_host_masks(connection, invalid, keyboard, 2,
                          (1u << 2) | (1u << 3));
        sync_connection(connection);
        signal_byte('I');

        wait_command('P');
        expect_host_key_detail(connection, next_event(connection), invalid, 2, 90, 5, 5,
                               50, 1);
        expect_host_key_detail(connection, next_event(connection), invalid, 2, 90, 3, 5,
                               50, 1);
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                90, 1, 1, 0x1F03, 50, 2);
        expect_no_event(connection);
        signal_byte('P');

        wait_command('U');
        xcb_void_cookie_t unmap = xcb_unmap_window_checked(connection, invalid);
        xcb_generic_error_t *error = xcb_request_check(connection, unmap);
        CHECK(error == NULL, "UnmapWindow failed: %u",
              error ? error->error_code : 0);
        free(error);
        sync_connection(connection);
        signal_byte('u');

        wait_command('D');
        expect_xkb_state_notify(connection, next_event(connection), xkb_base,
                                90, 0, 1, 0x1F03, 0, 0);
        expect_no_event(connection);
        signal_byte('D');
    } else if (strcmp(mode, "host_input_paired_freeze") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t w = create_window(
            connection, screen, 0, 0, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        set_focus(connection, w);
        const uint16_t keyboard[] = {5, 3};
        select_host_masks(connection, w, keyboard, 2,
                          (1u << 2) | (1u << 3));
        sync_connection(connection);
        signal_byte('R');

        /* Cross-device sync freeze from a master pointer grab. */
        wait_command('G');
        CHECK(grab_master_device(connection, w, 2, 0, 0, 1u << 6) == 0,
              "sync master pointer grab failed");
        sync_connection(connection);
        signal_byte('g');

        wait_command('N');
        expect_no_event(connection);
        signal_byte('n');

        wait_command('U');
        ungrab_master_device(connection, 2);
        signal_byte('u');

        wait_command('N');
        expect_no_event(connection);
        signal_byte('n');

        /* Replay a reported master key press from a sync keyboard grab. */
        wait_command('G');
        CHECK(grab_master_device(connection, w, 3, 0, 1,
                                 (1u << 2) | (1u << 3)) == 0,
              "sync master keyboard grab failed");
        sync_connection(connection);
        signal_byte('g');

        wait_command('N');
        expect_no_event(connection);
        signal_byte('n');

        wait_command('S');
        allow_events_raw(connection, 3, 1);
        signal_byte('s');

        wait_command('P');
        expect_host_key_detail(connection, next_event(connection), w, 2, 40, 5, 5,
                               50, 0);
        expect_host_key_detail(connection, next_event(connection), w, 2, 40, 3, 5,
                               50, 0);
        expect_no_event(connection);
        signal_byte('p');

        wait_command('Y');
        allow_events_raw(connection, 3, 2);
        expect_host_key_detail(connection, next_event(connection), w, 2, 40, 3, 5,
                               50, 0);
        expect_no_event(connection);
        signal_byte('y');

        wait_command('D');
        expect_no_event(connection);
        signal_byte('d');
    } else if (strcmp(mode, "host_input_paired_revoke") == 0) {
        negotiate_xi2_2_3(connection);
        xcb_window_t w = create_window(
            connection, screen, 0, 0, 1,
            XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_KEY_RELEASE);
        set_focus(connection, w);
        const uint16_t keyboards[] = {5, 7, 8, 3};
        select_host_masks(connection, w, keyboards, 4,
                          (1u << 2) | (1u << 3));
        sync_connection(connection);
        signal_byte('R');

        wait_command('O');
        expect_host_key_detail(connection, next_event(connection), w, 2, 20, 8, 8,
                               38, 0);
        expect_host_key_detail(connection, next_event(connection), w, 2, 20, 3, 8,
                               38, 0);
        expect_no_event(connection);
        signal_byte('O');

        wait_command('S');
        expect_host_key_detail(connection, next_event(connection), w, 2, 30, 5, 5,
                               50, 0);
        expect_host_key_detail(connection, next_event(connection), w, 2, 30, 3, 5,
                               50, 0);
        expect_no_event(connection);
        signal_byte('S');

        wait_command('V');
        expect_host_key_detail(connection, next_event(connection), w, 3, 40, 5, 5,
                               50, 0);
        expect_host_key_detail(connection, next_event(connection), w, 3, 40, 3, 5,
                               50, 0);
        expect_no_event(connection);
        signal_byte('V');

        wait_command('P');
        expect_host_key_detail(connection, next_event(connection), w, 2, 50, 7, 7,
                               50, 0);
        expect_host_key_detail(connection, next_event(connection), w, 2, 50, 3, 7,
                               50, 0);
        expect_no_event(connection);
        signal_byte('P');

        wait_command('D');
        expect_host_key_detail(connection, next_event(connection), w, 3, 60, 7, 7,
                               50, 0);
        expect_host_key_detail(connection, next_event(connection), w, 3, 60, 3, 7,
                               50, 0);
        expect_no_event(connection);
        signal_byte('D');

        wait_command('O');
        expect_host_key_detail(connection, next_event(connection), w, 3, 70, 8, 8,
                               38, 0);
        expect_host_key_detail(connection, next_event(connection), w, 3, 70, 3, 8,
                               38, 0);
        expect_no_event(connection);
        signal_byte('O');
    } else {
        CHECK(0, "unknown mode %s", mode);
    }
    xcb_disconnect(connection);
    return 0;
}
