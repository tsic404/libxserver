/*
 * XCB client fixture for the XC-MISC 1.1 wire path (client-side only).
 *
 * It runs against a libxserver socket on fd 0, discovers XC-MISC with the
 * ordinary XCB query, sends XC-MISC requests through xcb_send_request, and
 * creates pixmaps with the returned IDs.  XCB is used only as the client
 * fixture; this is not evidence that a real application depends on XC-MISC.
 */
#include <xcb/xcb.h>
#include <xcb/xcbext.h>

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/uio.h>

#define CHECK(condition, ...)                                                  \
    do {                                                                       \
        if (!(condition)) {                                                    \
            fprintf(stderr, "FAIL xcb-xcmisc-grant: ");                        \
            fprintf(stderr, __VA_ARGS__);                                      \
            fprintf(stderr, "\n");                                             \
            exit(1);                                                           \
        }                                                                      \
    } while (0)

static xcb_extension_t xcmisc = { "XC-MISC", 0 };

/* Build a full request (header included) and let XCB queue it. */
static unsigned int send_request(xcb_connection_t *connection, uint8_t major,
                                 uint8_t minor, const void *body,
                                 size_t body_len, int is_void)
{
    size_t total = 4 + body_len;
    CHECK(total % 4 == 0 && total / 4 <= UINT16_MAX, "bad request length %zu", total);
    uint8_t *request = calloc(1, total);
    CHECK(request != NULL, "request alloc");
    request[0] = major;
    request[1] = minor;
    uint16_t units = (uint16_t)(total / 4);
    memcpy(request + 2, &units, sizeof(units));
    if (body_len != 0) {
        memcpy(request + 4, body, body_len);
    }

    /* xcb_send_request may use vector[-1] and vector[-2]. */
    struct iovec vector[3];
    memset(vector, 0, sizeof(vector));
    vector[2].iov_base = request;
    vector[2].iov_len = total;
    xcb_protocol_request_t protocol = {
        .count = 1,
        .ext = &xcmisc,
        .opcode = minor,
        .isvoid = (uint8_t)is_void,
    };
    unsigned int sequence = xcb_send_request(connection, 0, &vector[2], &protocol);
    xcb_flush(connection);
    free(request);
    CHECK(sequence != 0, "xcb_send_request returned 0");
    CHECK(xcb_connection_has_error(connection) == 0, "connection error after send");
    return sequence;
}

int main(void)
{
    xcb_auth_info_t auth = {
        .namelen = (int)strlen("MIT-MAGIC-COOKIE-1"),
        .name = "MIT-MAGIC-COOKIE-1",
        .datalen = (int)strlen("acceptance-cookie"),
        .data = "acceptance-cookie",
    };
    xcb_connection_t *connection = xcb_connect_to_fd(0, &auth);
    CHECK(connection != NULL, "xcb_connect_to_fd");
    CHECK(xcb_connection_has_error(connection) == 0, "XCB setup failed");

    const xcb_query_extension_reply_t *extension =
        xcb_get_extension_data(connection, &xcmisc);
    CHECK(extension != NULL && extension->present, "XC-MISC not present");
    CHECK(extension->major_opcode >= 128, "major opcode %u", extension->major_opcode);
    CHECK(extension->first_event == 0 && extension->first_error == 0,
          "XC-MISC reported bases");

    const xcb_setup_t *setup = xcb_get_setup(connection);
    CHECK(setup != NULL, "setup");
    xcb_screen_iterator_t screens = xcb_setup_roots_iterator(setup);
    CHECK(screens.rem > 0 && screens.data != NULL, "setup has no root screen");
    xcb_window_t root = screens.data->root;

    /* GetVersion(1, 1) -> 1.1. */
    uint8_t version_body[4];
    uint16_t client_major = 1;
    uint16_t client_minor = 1;
    memcpy(version_body, &client_major, sizeof(client_major));
    memcpy(version_body + 2, &client_minor, sizeof(client_minor));
    unsigned int sequence = send_request(connection, extension->major_opcode, 0,
                                         version_body, sizeof(version_body), 0);
    xcb_generic_error_t *error = NULL;
    void *reply = xcb_wait_for_reply(connection, sequence, &error);
    CHECK(error == NULL, "GetVersion error %d", error ? error->error_code : -1);
    CHECK(reply != NULL, "GetVersion reply");
    uint16_t server_major;
    uint16_t server_minor;
    memcpy(&server_major, (uint8_t *)reply + 8, sizeof(server_major));
    memcpy(&server_minor, (uint8_t *)reply + 10, sizeof(server_minor));
    CHECK(server_major == 1 && server_minor == 1,
          "server version %u.%u", server_major, server_minor);
    free(reply);

    /* GetXIDRange. */
    sequence = send_request(connection, extension->major_opcode, 1, NULL, 0, 0);
    reply = xcb_wait_for_reply(connection, sequence, &error);
    CHECK(error == NULL, "GetXIDRange error %d", error ? error->error_code : -1);
    CHECK(reply != NULL, "GetXIDRange reply");
    uint32_t range_start;
    uint32_t range_count;
    memcpy(&range_start, (uint8_t *)reply + 8, sizeof(range_start));
    memcpy(&range_count, (uint8_t *)reply + 12, sizeof(range_count));
    free(reply);
    CHECK(range_count > 0 && range_count <= 256, "range count %u", range_count);
    CHECK(range_start != 0 && (range_start & ~setup->resource_id_mask) ==
                                 setup->resource_id_base,
          "range start %#x outside setup", range_start);

    /* GetXIDList(2). */
    uint8_t list_body[4] = { 2, 0, 0, 0 };
    sequence = send_request(connection, extension->major_opcode, 2, list_body,
                            sizeof(list_body), 0);
    reply = xcb_wait_for_reply(connection, sequence, &error);
    CHECK(error == NULL, "GetXIDList error %d", error ? error->error_code : -1);
    CHECK(reply != NULL, "GetXIDList reply");
    uint32_t ids_len;
    memcpy(&ids_len, (uint8_t *)reply + 8, sizeof(ids_len));
    CHECK(ids_len == 2, "list length %u", ids_len);
    const uint32_t *ids = (const uint32_t *)((const uint8_t *)reply + 32);
    CHECK(ids[0] != 0 && ids[1] != 0 && ids[0] != ids[1], "list IDs %#x %#x", ids[0],
          ids[1]);
    CHECK((ids[0] & ~setup->resource_id_mask) == setup->resource_id_base &&
              (ids[1] & ~setup->resource_id_mask) == setup->resource_id_base,
          "list IDs outside setup");
    CHECK(!(ids[0] >= range_start && ids[0] < range_start + range_count) &&
              !(ids[1] >= range_start && ids[1] < range_start + range_count),
          "list IDs overlap the range");
    uint32_t first = range_start;
    uint32_t second = ids[0];
    free(reply);

    /* Checked pixmap creates with IDs returned by XC-MISC. */
    xcb_void_cookie_t create = xcb_create_pixmap_checked(
        connection, 24, first, root, 4, 4);
    error = xcb_request_check(connection, create);
    CHECK(error == NULL, "CreatePixmap(%#x) error %d", first,
          error ? error->error_code : -1);

    create = xcb_create_pixmap_checked(connection, 24, second, root, 4, 4);
    error = xcb_request_check(connection, create);
    CHECK(error == NULL, "CreatePixmap(%#x) error %d", second,
          error ? error->error_code : -1);

    uint32_t drawables[2] = { first, second };
    for (int index = 0; index < 2; index++) {
        xcb_get_geometry_cookie_t geometry =
            xcb_get_geometry(connection, drawables[index]);
        xcb_get_geometry_reply_t *geometry_reply =
            xcb_get_geometry_reply(connection, geometry, &error);
        CHECK(error == NULL && geometry_reply != NULL, "GetGeometry(%#x)",
              drawables[index]);
        CHECK(geometry_reply->width == 4 && geometry_reply->height == 4 &&
                  geometry_reply->depth == 24,
              "geometry %ux%u depth %u", geometry_reply->width,
              geometry_reply->height, geometry_reply->depth);
        free(geometry_reply);
    }

    for (int index = 0; index < 2; index++) {
        xcb_void_cookie_t free_cookie = xcb_free_pixmap_checked(connection, drawables[index]);
        error = xcb_request_check(connection, free_cookie);
        CHECK(error == NULL, "FreePixmap(%#x) error %d", drawables[index],
              error ? error->error_code : -1);
    }

    xcb_disconnect(connection);
    printf("PASS xcb-xcmisc-grant\n");
    return 0;
}
