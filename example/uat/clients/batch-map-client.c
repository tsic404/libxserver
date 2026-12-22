/*
 * batch-map-client: an independent X11 client for the XWM batch-map UAT.
 *
 * It connects through the compositor's authenticated X11 endpoint, creates
 * exactly two distinguishable managed top-levels A and B, and sends one
 * MapSubwindows(root) request.  After that write it only reads: both MapNotify
 * events must arrive from the host's policy decisions without any further
 * client write.  Then it queries the tree, geometry and attributes of both
 * windows and holds the connection open until asked to stop.
 *
 * Evidence is JSON lines in --log: stack order (bottom-to-top as the wire
 * reply defines it), the single MapSubwindows write, the MapNotify events and
 * the post-map QueryTree/GetGeometry/GetWindowAttributes replies.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <getopt.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#define OP_CREATE_WINDOW 1
#define OP_GET_WINDOW_ATTRIBUTES 3
#define OP_MAP_SUBWINDOWS 9
#define OP_GET_GEOMETRY 14
#define OP_QUERY_TREE 15

#define CW_BACK_PIXEL (1u << 1)
#define CW_EVENT_MASK (1u << 11)
#define STRUCTURE_NOTIFY_MASK (1u << 17)

#define EVENT_MAP_NOTIFY 19
#define EVENT_CONFIGURE_NOTIFY 22

struct client {
    int fd;
    FILE *log;
    uint32_t next_id;
    uint32_t id_base;
    uint32_t id_mask;
    uint32_t root;
    uint16_t sequence;
};

struct window {
    const char *name;
    uint32_t xid;
    int16_t x;
    int16_t y;
    uint16_t width;
    uint16_t height;
    uint32_t color;
};

static volatile sig_atomic_t interrupted;

static void stop_on_signal(int signal_number) {
    (void)signal_number;
    interrupted = 1;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000u + (uint64_t)ts.tv_nsec;
}

static uint64_t now_ms(void) {
    return now_ns() / 1000000u;
}

static void log_event(struct client *client, const char *format, ...) {
    if (client->log == NULL) {
        return;
    }
    uint64_t ns = now_ns();
    fprintf(client->log, "{\"t_ms\":%llu,\"t_ns\":%llu,",
            (unsigned long long)(ns / 1000000u), (unsigned long long)ns);
    va_list args;
    va_start(args, format);
    vfprintf(client->log, format, args);
    va_end(args);
    fprintf(client->log, "}\n");
    fflush(client->log);
}

static void put16(uint8_t *out, uint16_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)(value >> 8);
}

static void put32(uint8_t *out, uint32_t value) {
    out[0] = (uint8_t)(value & 0xffu);
    out[1] = (uint8_t)((value >> 8) & 0xffu);
    out[2] = (uint8_t)((value >> 16) & 0xffu);
    out[3] = (uint8_t)(value >> 24);
}

static uint16_t get16(const uint8_t *in) {
    return (uint16_t)((uint16_t)in[0] | ((uint16_t)in[1] << 8));
}

static uint32_t get32(const uint8_t *in) {
    return (uint32_t)in[0] | ((uint32_t)in[1] << 8) |
           ((uint32_t)in[2] << 16) | ((uint32_t)in[3] << 24);
}

static bool write_all(int fd, const void *data, size_t size) {
    const uint8_t *bytes = data;
    while (size > 0) {
        ssize_t written = write(fd, bytes, size);
        if (written < 0) {
            if (errno == EINTR) {
                continue;
            }
            return false;
        }
        bytes += written;
        size -= (size_t)written;
    }
    return true;
}

static bool read_exact(int fd, void *data, size_t size) {
    uint8_t *bytes = data;
    while (size > 0) {
        ssize_t got = read(fd, bytes, size);
        if (got <= 0) {
            if (got < 0 && errno == EINTR) {
                continue;
            }
            return false;
        }
        bytes += got;
        size -= (size_t)got;
    }
    return true;
}

/* Read one X11 message.  Returns -1 on stream failure, 0 for error, 1 for
 * reply and the event type otherwise. */
static int read_packet(struct client *client, uint8_t *out, size_t capacity) {
    if (!read_exact(client->fd, out, 4)) {
        return -1;
    }
    size_t total = 32;
    size_t have = 4;
    if (out[0] == 1) {
        if (!read_exact(client->fd, out + 4, 4)) {
            return -1;
        }
        have = 8;
        total = 32 + (size_t)get32(out + 4) * 4u;
    }
    if (total > capacity) {
        return -1;
    }
    if (!read_exact(client->fd, out + have, total - have)) {
        return -1;
    }
    return out[0];
}

static bool connect_display(struct client *client, const char *socket_path,
                            const uint8_t *cookie, size_t cookie_len) {
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        return false;
    }
    struct sockaddr_un address = {.sun_family = AF_UNIX};
    snprintf(address.sun_path, sizeof(address.sun_path), "%s", socket_path);
    if (connect(fd, (struct sockaddr *)&address, sizeof(address)) < 0) {
        close(fd);
        return false;
    }
    client->fd = fd;
    static const char auth_name[] = "MIT-MAGIC-COOKIE-1";
    size_t name_len = sizeof(auth_name) - 1u;
    size_t name_padded = (name_len + 3u) & ~(size_t)3u;
    size_t data_padded = (cookie_len + 3u) & ~(size_t)3u;
    size_t total = 12 + name_padded + data_padded;
    uint8_t *request = calloc(1, total);
    if (request == NULL) {
        return false;
    }
    request[0] = 'l';
    put16(request + 2, 11);
    put16(request + 4, 0);
    put16(request + 6, (uint16_t)name_len);
    put16(request + 8, (uint16_t)cookie_len);
    memcpy(request + 12, auth_name, name_len);
    memcpy(request + 12 + name_padded, cookie, cookie_len);
    bool written = write_all(fd, request, total);
    free(request);
    if (!written) {
        return false;
    }
    uint8_t header[8];
    if (!read_exact(fd, header, sizeof(header)) || header[0] != 1) {
        return false;
    }
    size_t rest = (size_t)get16(header + 6) * 4u;
    if (rest < 32u || rest > 65536u) {
        return false;
    }
    uint8_t *message = calloc(1, 8u + rest);
    if (message == NULL) {
        return false;
    }
    memcpy(message, header, sizeof(header));
    if (!read_exact(fd, message + 8, rest)) {
        free(message);
        return false;
    }
    if (message[0] != 1 || 8u + rest < 40u) {
        free(message);
        return false;
    }
    client->id_base = get32(message + 12);
    client->id_mask = get32(message + 16);
    uint16_t vendor_length = get16(message + 24);
    size_t vendor_padded = ((size_t)vendor_length + 3u) & ~(size_t)3u;
    size_t formats = message[29];
    size_t screen_start = 40u + vendor_padded + formats * 8u;
    if (8u + rest < screen_start + 40u) {
        free(message);
        return false;
    }
    client->root = get32(message + screen_start);
    free(message);
    return true;
}

/* Send one request and return its sequence number. */
static uint16_t send_request(struct client *client, const uint8_t *request,
                             size_t length) {
    uint16_t sequence = client->sequence++;
    if (!write_all(client->fd, request, length)) {
        return 0;
    }
    return sequence;
}

static bool send_create_window(struct client *client, const struct window *window) {
    uint32_t mask = CW_BACK_PIXEL | CW_EVENT_MASK;
    uint32_t values[2] = {window->color, STRUCTURE_NOTIFY_MASK};
    uint8_t request[40];
    memset(request, 0, sizeof(request));
    request[0] = OP_CREATE_WINDOW;
    request[1] = 0; /* depth: CopyFromParent */
    put16(request + 2, 10); /* header + wid + parent + geometry + visual +
                               value mask + two values */
    put32(request + 4, window->xid);
    put32(request + 8, client->root);
    put16(request + 12, (uint16_t)window->x);
    put16(request + 14, (uint16_t)window->y);
    put16(request + 16, window->width);
    put16(request + 18, window->height);
    put16(request + 20, 0); /* border width */
    put16(request + 22, 1); /* InputOutput */
    put32(request + 24, 0); /* CopyFromParent visual */
    put32(request + 28, mask);
    put32(request + 32, values[0]);
    put32(request + 36, values[1]);
    return send_request(client, request, sizeof(request)) != 0;
}

static bool send_map_subwindows(struct client *client, uint16_t *sequence_out) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_MAP_SUBWINDOWS;
    put16(request + 2, 2);
    put32(request + 4, client->root);
    uint16_t sequence = send_request(client, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    if (sequence_out != NULL) {
        *sequence_out = sequence;
    }
    return true;
}

static bool send_query_tree(struct client *client, uint16_t *sequence_out) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_QUERY_TREE;
    put16(request + 2, 2);
    put32(request + 4, client->root);
    uint16_t sequence = send_request(client, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    if (sequence_out != NULL) {
        *sequence_out = sequence;
    }
    return true;
}

static bool send_get_geometry(struct client *client, uint32_t window,
                              uint16_t *sequence_out) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_GEOMETRY;
    put16(request + 2, 2);
    put32(request + 4, window);
    uint16_t sequence = send_request(client, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    if (sequence_out != NULL) {
        *sequence_out = sequence;
    }
    return true;
}

static bool send_get_window_attributes(struct client *client, uint32_t window,
                                       uint16_t *sequence_out) {
    uint8_t request[8];
    memset(request, 0, sizeof(request));
    request[0] = OP_GET_WINDOW_ATTRIBUTES;
    put16(request + 2, 2);
    put32(request + 4, window);
    uint16_t sequence = send_request(client, request, sizeof(request));
    if (sequence == 0) {
        return false;
    }
    if (sequence_out != NULL) {
        *sequence_out = sequence;
    }
    return true;
}

static bool send_configure_map_batch(struct client *client,
                                     const struct window *configure_window,
                                     const struct window *map_window,
                                     uint16_t *configure_sequence,
                                     uint16_t *map_sequence) {
    uint8_t batch[28];
    memset(batch, 0, sizeof(batch));
    batch[0] = 12; /* ConfigureWindow */
    put16(batch + 2, 5);
    put32(batch + 4, configure_window->xid);
    put16(batch + 8, (1u << 2) | (1u << 3)); /* width | height */
    put32(batch + 12, 0xffffu);
    put32(batch + 16, 0xffffu);
    batch[20] = 8; /* MapWindow */
    put16(batch + 22, 2);
    put32(batch + 24, map_window->xid);
    uint16_t first = client->sequence++;
    uint16_t second = client->sequence++;
    if (!write_all(client->fd, batch, sizeof(batch))) {
        return false;
    }
    *configure_sequence = first;
    *map_sequence = second;
    return true;
}

static void log_map_notify(struct client *client, const uint8_t *event) {
    log_event(client,
              "\"event\":\"map_notify\",\"event_window\":%u,\"window\":%u,"
              "\"sequence\":%u",
              get32(event + 4), get32(event + 8), get16(event + 2));
}

static bool wait_for_reply(struct client *client, uint16_t sequence,
                           uint8_t *reply, size_t capacity) {
    for (int attempts = 0; attempts < 1024; attempts++) {
        struct pollfd pfd = {.fd = client->fd, .events = POLLIN};
        int ready = poll(&pfd, 1, 100);
        if (ready <= 0) {
            continue;
        }
        int type = read_packet(client, reply, capacity);
        if (type < 0) {
            log_event(client, "\"event\":\"connection_closed\"");
            return false;
        }
        if (type == 0) {
            log_event(client, "\"event\":\"error\",\"code\":%u,\"request\":%u",
                      reply[1], get16(reply + 10));
            return false;
        }
        if (type == 1) {
            if (get16(reply + 2) == sequence) {
                return true;
            }
            continue;
        }
        if (type == EVENT_MAP_NOTIFY) {
            log_map_notify(client, reply);
        }
    }
    log_event(client, "\"event\":\"reply_timeout\",\"sequence\":%u", sequence);
    return false;
}

static bool read_stack(struct client *client, const char *name,
                       uint32_t *children, size_t child_capacity,
                       size_t *child_count) {
    uint16_t sequence = 0;
    if (!send_query_tree(client, &sequence)) {
        return false;
    }
    uint8_t reply[1024];
    if (!wait_for_reply(client, sequence, reply, sizeof(reply))) {
        return false;
    }
    uint16_t count = get16(reply + 16);
    if (count > child_capacity) {
        return false;
    }
    char order[256];
    size_t used = 0;
    order[0] = '\0';
    for (uint16_t index = 0; index < count; index++) {
        children[index] = get32(reply + 32 + (size_t)index * 4u);
        int written = snprintf(order + used, sizeof(order) - used,
                               "%s%u", index == 0 ? "" : ",", children[index]);
        if (written < 0) {
            return false;
        }
        used += (size_t)written;
    }
    *child_count = count;
    log_event(client,
              "\"event\":\"%s\",\"root\":%u,\"parent\":%u,\"order\":"
              "\"bottom_to_top\",\"children\":[%s]",
              name, get32(reply + 8), get32(reply + 12), order);
    return true;
}

static bool query_window(struct client *client, const struct window *window,
                         uint32_t *map_state_out) {
    uint16_t sequence = 0;
    if (!send_get_geometry(client, window->xid, &sequence)) {
        return false;
    }
    uint8_t reply[64];
    if (!wait_for_reply(client, sequence, reply, sizeof(reply))) {
        return false;
    }
    int16_t x = (int16_t)get16(reply + 12);
    int16_t y = (int16_t)get16(reply + 14);
    uint16_t width = get16(reply + 16);
    uint16_t height = get16(reply + 18);
    log_event(client,
              "\"event\":\"geometry\",\"name\":\"%s\",\"xid\":%u,"
              "\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u",
              window->name, window->xid, x, y, width, height);
    if (x != window->x || y != window->y || width != window->width ||
        height != window->height) {
        log_event(client, "\"event\":\"geometry_mismatch\",\"name\":\"%s\"",
                  window->name);
        return false;
    }
    if (!send_get_window_attributes(client, window->xid, &sequence)) {
        return false;
    }
    if (!wait_for_reply(client, sequence, reply, sizeof(reply))) {
        return false;
    }
    uint32_t map_state = reply[26];
    *map_state_out = map_state;
    log_event(client,
              "\"event\":\"attributes\",\"name\":\"%s\",\"xid\":%u,"
              "\"map_state\":%u,\"visual\":%u",
              window->name, window->xid, map_state, get32(reply + 8));
    return true;
}

static int hold_connection(struct client *client, int hold_ms);

static int run_limit_settlement(struct client *client,
                                const struct window *windows, int hold_ms) {
    uint16_t configure_sequence = 0;
    uint16_t map_sequence = 0;
    if (!send_configure_map_batch(client, &windows[0], &windows[1],
                                  &configure_sequence, &map_sequence)) {
        log_event(client, "\"event\":\"limit_requests_write_failed\"");
        return 1;
    }
    log_event(client,
              "\"event\":\"limit_requests_sent\",\"configure_window\":%u,"
              "\"map_window\":%u,\"configure_sequence\":%u,"
              "\"map_sequence\":%u,\"configure_width\":65535,"
              "\"configure_height\":65535",
              windows[0].xid, windows[1].xid, configure_sequence, map_sequence);
    bool configure_notify = false;
    bool mapped_b = false;
    uint64_t deadline = now_ms() + 10000;
    while ((!configure_notify || !mapped_b) && now_ms() < deadline) {
        struct pollfd pfd = {.fd = client->fd, .events = POLLIN};
        int ready = poll(&pfd, 1, 100);
        if (ready < 0) {
            if (errno == EINTR) {
                continue;
            }
            return 1;
        }
        if (ready == 0) {
            continue;
        }
        uint8_t packet[1024];
        int type = read_packet(client, packet, sizeof(packet));
        if (type < 0) {
            log_event(client, "\"event\":\"connection_closed\"");
            return 1;
        }
        if (type == 0) {
            log_event(client, "\"event\":\"error\",\"code\":%u,\"request\":%u",
                      packet[1], get16(packet + 10));
            return 1;
        }
        if (type == EVENT_CONFIGURE_NOTIFY) {
            uint32_t window = get32(packet + 8);
            log_event(client,
                      "\"event\":\"configure_notify\",\"event_window\":%u,"
                      "\"window\":%u,\"sequence\":%u,\"x\":%d,\"y\":%d,"
                      "\"width\":%u,\"height\":%u",
                      get32(packet + 4), window, get16(packet + 2),
                      (int16_t)get16(packet + 16),
                      (int16_t)get16(packet + 18), get16(packet + 20),
                      get16(packet + 22));
            if (window == windows[0].xid) {
                configure_notify = true;
            }
        } else if (type == EVENT_MAP_NOTIFY) {
            log_map_notify(client, packet);
            uint32_t window = get32(packet + 8);
            if (window == windows[0].xid) {
                log_event(client,
                          "\"event\":\"unexpected_map_notify\",\"window\":%u",
                          window);
                return 1;
            }
            if (window == windows[1].xid) {
                mapped_b = true;
            }
        }
    }
    if (!configure_notify || !mapped_b) {
        log_event(client,
                  "\"event\":\"limit_settlement_timeout\","
                  "\"configure_notify\":%s,\"mapped_b\":%s",
                  configure_notify ? "true" : "false",
                  mapped_b ? "true" : "false");
        return 1;
    }
    log_event(client, "\"event\":\"limit_events_complete\"");
    uint32_t map_state_a = 0;
    uint32_t map_state_b = 0;
    if (!query_window(client, &windows[0], &map_state_a) ||
        !query_window(client, &windows[1], &map_state_b)) {
        return 1;
    }
    if (map_state_a != 0 || map_state_b != 2) {
        log_event(client,
                  "\"event\":\"limit_settlement_bad_state\","
                  "\"a_map_state\":%u,\"b_map_state\":%u",
                  map_state_a, map_state_b);
        return 1;
    }
    log_event(client,
              "\"event\":\"verified\",\"mode\":\"limit_settlement\","
              "\"windows\":2,\"a_map_state\":%u,\"b_map_state\":%u,"
              "\"a\":%u,\"b\":%u",
              map_state_a, map_state_b, windows[0].xid, windows[1].xid);
    return hold_connection(client, hold_ms);
}

static int hold_connection(struct client *client, int hold_ms) {
    uint64_t deadline = now_ms() + (uint64_t)hold_ms;
    while (!interrupted && now_ms() < deadline) {
        struct pollfd pfd = {.fd = client->fd, .events = POLLIN};
        int ready = poll(&pfd, 1, 100);
        if (ready < 0) {
            if (errno == EINTR) {
                continue;
            }
            return 1;
        }
        if (ready == 0) {
            continue;
        }
        uint8_t packet[1024];
        int type = read_packet(client, packet, sizeof(packet));
        if (type < 0) {
            log_event(client, "\"event\":\"connection_closed\"");
            return 1;
        }
        if (type == 0) {
            log_event(client, "\"event\":\"error\",\"code\":%u,\"request\":%u",
                      packet[1], get16(packet + 10));
            return 1;
        }
        if (type == EVENT_MAP_NOTIFY) {
            log_map_notify(client, packet);
        }
    }
    log_event(client, "\"event\":\"closing\"");
    close(client->fd);
    if (client->log != NULL) {
        fclose(client->log);
    }
    return 0;
}

static bool stack_matches(const uint32_t *children, size_t count,
                          uint32_t a, uint32_t b, bool allow_other) {
    if (!allow_other) {
        return count == 2 && children[0] == a && children[1] == b;
    }
    bool saw_a = false;
    bool saw_b = false;
    for (size_t index = 0; index < count; index++) {
        if (children[index] == a) {
            saw_a = true;
        } else if (children[index] == b && saw_a) {
            saw_b = true;
        }
    }
    return saw_a && saw_b;
}

int main(int argc, char *argv[]) {
    struct client client = {0};
    const char *socket_path = NULL;
    const char *cookie_hex = NULL;
    const char *log_path = NULL;
    int hold_ms = 20000;
    bool oversized_configure = false;
    bool allow_other_children = false;
    static const struct option options[] = {
        {"socket", required_argument, NULL, 's'},
        {"cookie", required_argument, NULL, 'c'},
        {"log", required_argument, NULL, 'l'},
        {"hold-ms", required_argument, NULL, 'h'},
        {"oversized-configure", no_argument, NULL, 'O'},
        {"allow-other-children", no_argument, NULL, 'A'},
        {NULL, 0, NULL, 0},
    };
    int option = 0;
    while ((option = getopt_long(argc, argv, "", options, NULL)) != -1) {
        switch (option) {
        case 's': socket_path = optarg; break;
        case 'c': cookie_hex = optarg; break;
        case 'l': log_path = optarg; break;
        case 'h': hold_ms = atoi(optarg); break;
        case 'O': oversized_configure = true; break;
        case 'A': allow_other_children = true; break;
        default:
            fprintf(stderr, "usage: batch-map-client --socket PATH --cookie HEX "
                            "[--log PATH] [--hold-ms N] "
                            "[--oversized-configure] [--allow-other-children]\n");
            return 2;
        }
    }
    if (socket_path == NULL || cookie_hex == NULL) {
        fprintf(stderr, "batch-map-client requires --socket and --cookie\n");
        return 2;
    }
    uint8_t cookie[64];
    size_t cookie_len = 0;
    size_t hex_len = strlen(cookie_hex);
    if (hex_len == 0 || hex_len % 2 != 0) {
        fprintf(stderr, "invalid cookie\n");
        return 2;
    }
    for (size_t i = 0; i < hex_len; i += 2) {
        unsigned int value = 0;
        if (sscanf(cookie_hex + i, "%2x", &value) != 1 ||
            cookie_len >= sizeof(cookie)) {
            fprintf(stderr, "invalid cookie\n");
            return 2;
        }
        cookie[cookie_len++] = (uint8_t)value;
    }
    client.log = log_path != NULL ? fopen(log_path, "w") : NULL;
    if (log_path != NULL && client.log == NULL) {
        perror("log");
        return 1;
    }
    signal(SIGTERM, stop_on_signal);
    signal(SIGINT, stop_on_signal);
    if (!connect_display(&client, socket_path, cookie, cookie_len)) {
        fprintf(stderr, "batch-map-client: connect/setup failed\n");
        return 1;
    }
    client.sequence = 1;
    client.next_id = 1;
    log_event(&client,
              "\"event\":\"connected\",\"root\":%u,\"id_base\":%u,\"id_mask\":%u,"
              "\"pid\":%d",
              client.root, client.id_base, client.id_mask, (int)getpid());
    struct window windows[2] = {
        {.name = "A",
         .xid = client.id_base + client.next_id++,
         .x = 80,
         .y = 100,
         .width = 220,
         .height = 160,
         .color = 0x00cc2233u},
        {.name = "B",
         .xid = client.id_base + client.next_id++,
         .x = 360,
         .y = 140,
         .width = 240,
         .height = 180,
         .color = 0x0022aa66u},
    };
    for (size_t index = 0; index < 2; index++) {
        if (!send_create_window(&client, &windows[index])) {
            fprintf(stderr, "batch-map-client: create failed\n");
            return 1;
        }
        log_event(&client,
                  "\"event\":\"window_created\",\"name\":\"%s\",\"xid\":%u,"
                  "\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u,"
                  "\"color\":\"%06x\"",
                  windows[index].name, windows[index].xid, windows[index].x,
                  windows[index].y, windows[index].width, windows[index].height,
                  windows[index].color);
    }
    if (oversized_configure) {
        return run_limit_settlement(&client, windows, hold_ms);
    }
    uint32_t children[16];
    size_t child_count = 0;
    if (!read_stack(&client, "stack_before", children, 16, &child_count)) {
        return 1;
    }
    if (!stack_matches(children, child_count, windows[0].xid,
                       windows[1].xid, allow_other_children)) {
        fprintf(stderr, "batch-map-client: unexpected root stack before map\n");
        return 1;
    }
    uint16_t map_sequence = 0;
    if (!send_map_subwindows(&client, &map_sequence)) {
        fprintf(stderr, "batch-map-client: MapSubwindows write failed\n");
        return 1;
    }
    log_event(&client,
              "\"event\":\"map_subwindows_sent\",\"root\":%u,"
              "\"request_bytes\":8,\"sequence\":%u",
              client.root, map_sequence);

    /* No further writes until both mapping decisions are visible. */
    bool mapped_a = false;
    bool mapped_b = false;
    uint64_t deadline = now_ms() + 10000;
    while (!(mapped_a && mapped_b) && now_ms() < deadline) {
        struct pollfd pfd = {.fd = client.fd, .events = POLLIN};
        int ready = poll(&pfd, 1, 100);
        if (ready < 0) {
            if (errno == EINTR) {
                continue;
            }
            break;
        }
        if (ready == 0) {
            continue;
        }
        uint8_t packet[1024];
        int type = read_packet(&client, packet, sizeof(packet));
        if (type < 0) {
            log_event(&client, "\"event\":\"connection_closed\"");
            return 1;
        }
        if (type == 0) {
            log_event(&client, "\"event\":\"error\",\"code\":%u,\"request\":%u",
                      packet[1], get16(packet + 10));
            return 1;
        }
        if (type == EVENT_MAP_NOTIFY) {
            log_map_notify(&client, packet);
            uint32_t window = get32(packet + 8);
            if (window == windows[0].xid) {
                mapped_a = true;
            }
            if (window == windows[1].xid) {
                mapped_b = true;
            }
        }
    }
    if (!(mapped_a && mapped_b)) {
        log_event(&client, "\"event\":\"map_notify_timeout\"");
        return 1;
    }
    log_event(&client, "\"event\":\"map_notifies_complete\"");

    if (!read_stack(&client, "stack_after", children, 16, &child_count)) {
        return 1;
    }
    if (!stack_matches(children, child_count, windows[0].xid,
                       windows[1].xid, allow_other_children)) {
        fprintf(stderr, "batch-map-client: unexpected root stack after map\n");
        return 1;
    }
    uint32_t map_state_a = 0;
    uint32_t map_state_b = 0;
    if (!query_window(&client, &windows[0], &map_state_a) ||
        !query_window(&client, &windows[1], &map_state_b)) {
        return 1;
    }
    if (map_state_a != 2 || map_state_b != 2) {
        fprintf(stderr, "batch-map-client: windows are not viewable\n");
        return 1;
    }
    log_event(&client,
              "\"event\":\"verified\",\"windows\":2,\"stack_order\":"
              "\"bottom_to_top\",\"a\":%u,\"b\":%u",
              windows[0].xid, windows[1].xid);
    return hold_connection(&client, hold_ms);
}
