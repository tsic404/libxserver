/*
 * Standalone X07 host fixture for SCN-X07 (local PRIMARY/CLIPBOARD copy/paste).
 *
 * The fixture links only the installed /usr/lib/libxserver.so and includes the
 * installed /usr/include/libxserver/libxserver.h.  It never reads the build
 * tree and does not use wlroots, Seatloom or Xlib: it creates one ABI v2
 * instance with core_modern | present_software (mask 0x9), exposes one real
 * xauth-authenticated X11 socket entry, adopts the connections as application
 * clients, and drives real GTK3 editors through the public input API.
 */
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

#include <libxserver.h>

#include "evidence.h"
#include "x07-host.h"

/* The installed v2 header masks the zero-status enumerator; 0 is the v2 OK
 * status on the candidate package (XSV_V2_AGAIN is 1). */
#define X07_V2_OK 0u
#define X07_HOST_ROOT_WIDTH 1024u
#define X07_HOST_ROOT_HEIGHT 768u
#define X07_HOST_CLIPBOARD_TEXT "alpha one"
#define X07_HOST_PRIMARY_TEXT "primary two"
#define X07_HOST_SWITCH_TEXT "omega new"

typedef struct {
    pid_t pid;
    app_connection *connection;
} spawned_app;

typedef struct {
    xsv_instance *inst;
    x07_evidence *ev;
    int listen_fd;
    int socket_owned;
    dev_t socket_dev;
    ino_t socket_ino;
    char display[32];
    char display_number[16];
    char socket_path[108];
    uint8_t cookie[X07_HOST_COOKIE_BYTES];
    char cookie_id[32];
    char xauth_path[X07_HOST_PATH_BYTES * 2];
    char workdir[X07_HOST_PATH_BYTES];
    char editor_path[X07_HOST_PATH_BYTES];
    FILE *record;
    uint64_t instance_generation;
    spawned_app spawns[4];
    int spawn_count;
    int adopted_fds[64];
    int adopted_count;
    pid_t children[4];
    int child_count;
} host_state;

static void pump_ms(host_state *state, int milliseconds);

static host_state *cleanup_state = NULL;

static int socket_path_is_owned(const host_state *state)
{
    struct stat path_stat;
    if (lstat(state->socket_path, &path_stat) != 0) {
        return 0;
    }
    return S_ISSOCK(path_stat.st_mode) && path_stat.st_dev == state->socket_dev &&
           path_stat.st_ino == state->socket_ino;
}

static void release_owned_socket(host_state *state)
{
    if (!state->socket_owned) {
        return;
    }
    if (socket_path_is_owned(state) && unlink(state->socket_path) != 0 &&
        errno != ENOENT) {
        fprintf(stderr, "WARN: unlink owned socket %s: %s\n", state->socket_path,
                strerror(errno));
    }
    state->socket_owned = 0;
}

static void release_owned_socket_at_exit(void)
{
    if (cleanup_state != NULL) {
        release_owned_socket(cleanup_state);
    }
}

static int open_x11_listener(host_state *state, char *error, size_t capacity)
{
    state->listen_fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (state->listen_fd < 0) {
        snprintf(error, capacity, "X11 socket: %s", strerror(errno));
        return -1;
    }
    struct sockaddr_un address;
    memset(&address, 0, sizeof(address));
    address.sun_family = AF_UNIX;
    snprintf(address.sun_path, sizeof(address.sun_path), "%s", state->socket_path);
    if (mkdir("/tmp/.X11-unix", 0777) != 0 && errno != EEXIST) {
        snprintf(error, capacity, "mkdir /tmp/.X11-unix: %s", strerror(errno));
        close(state->listen_fd);
        state->listen_fd = -1;
        return -1;
    }
    if (bind(state->listen_fd, (struct sockaddr *)&address, sizeof(address)) != 0) {
        if (errno == EADDRINUSE) {
            snprintf(error, capacity,
                     "X11 socket endpoint %s is already in use; existing endpoint "
                     "left untouched",
                     state->socket_path);
        } else {
            snprintf(error, capacity, "bind %s: %s", state->socket_path,
                     strerror(errno));
        }
        close(state->listen_fd);
        state->listen_fd = -1;
        return -1;
    }
    struct stat bound_stat;
    if (lstat(state->socket_path, &bound_stat) != 0) {
        snprintf(error, capacity, "lstat bound X11 socket %s: %s",
                 state->socket_path, strerror(errno));
        close(state->listen_fd);
        state->listen_fd = -1;
        return -1;
    }
    if (!S_ISSOCK(bound_stat.st_mode)) {
        snprintf(error, capacity, "bound X11 endpoint %s is not a socket",
                 state->socket_path);
        close(state->listen_fd);
        state->listen_fd = -1;
        return -1;
    }
    state->socket_dev = bound_stat.st_dev;
    state->socket_ino = bound_stat.st_ino;
    state->socket_owned = 1;
    if (listen(state->listen_fd, 8) != 0) {
        snprintf(error, capacity, "listen %s: %s", state->socket_path,
                 strerror(errno));
        release_owned_socket(state);
        close(state->listen_fd);
        state->listen_fd = -1;
        return -1;
    }
    int listen_flags = fcntl(state->listen_fd, F_GETFL, 0);
    if (listen_flags < 0 ||
        fcntl(state->listen_fd, F_SETFL, listen_flags | O_NONBLOCK) != 0) {
        snprintf(error, capacity, "nonblocking X11 listener: %s", strerror(errno));
        release_owned_socket(state);
        close(state->listen_fd);
        state->listen_fd = -1;
        return -1;
    }
    return 0;
}

static int self_test_socket_endpoints(FILE *out)
{
    char directory[] = "/tmp/x07-socket-test-XXXXXX";
    if (mkdtemp(directory) == NULL) {
        fprintf(out, "NEGATIVE occupied_x11_endpoint: setup failed %s FAIL\n",
                strerror(errno));
        return 1;
    }
    host_state state;
    memset(&state, 0, sizeof(state));
    state.listen_fd = -1;
    snprintf(state.socket_path, sizeof(state.socket_path), "%s/X0", directory);

    int failures = 0;
    int existing = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    struct sockaddr_un address;
    memset(&address, 0, sizeof(address));
    address.sun_family = AF_UNIX;
    snprintf(address.sun_path, sizeof(address.sun_path), "%s", state.socket_path);
    if (existing < 0 ||
        bind(existing, (struct sockaddr *)&address, sizeof(address)) != 0 ||
        listen(existing, 4) != 0) {
        fprintf(out, "NEGATIVE occupied_x11_endpoint: setup failed %s FAIL\n",
                strerror(errno));
        if (existing >= 0) {
            close(existing);
        }
        rmdir(directory);
        return 1;
    }
    struct stat before;
    if (lstat(state.socket_path, &before) != 0) {
        fprintf(out, "NEGATIVE occupied_x11_endpoint: lstat failed FAIL\n");
        failures++;
    }
    char error[512] = "";
    int opened = open_x11_listener(&state, error, sizeof(error));
    int rejected = opened != 0 && state.socket_owned == 0 && state.listen_fd < 0 &&
                   strstr(error, "already in use") != NULL;
    if (!rejected) {
        fprintf(out, "NEGATIVE occupied_x11_endpoint: not rejected FAIL\n");
        failures++;
    }
    struct stat after;
    int preserved = lstat(state.socket_path, &after) == 0 &&
                    S_ISSOCK(after.st_mode) && after.st_dev == before.st_dev &&
                    after.st_ino == before.st_ino;
    release_owned_socket(&state);
    preserved = preserved && lstat(state.socket_path, &after) == 0 &&
                after.st_dev == before.st_dev && after.st_ino == before.st_ino;
    int still_usable = 0;
    int client = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (client >= 0) {
        if (connect(client, (struct sockaddr *)&address, sizeof(address)) == 0) {
            int accepted = accept(existing, NULL, NULL);
            if (accepted >= 0) {
                close(accepted);
                still_usable = 1;
            }
        }
        close(client);
    }
    close(existing);
    if (preserved && still_usable) {
        fprintf(out,
                "NEGATIVE occupied_x11_endpoint: preserved existing endpoint PASS\n");
    } else {
        fprintf(out,
                "NEGATIVE occupied_x11_endpoint: existing endpoint not preserved FAIL\n");
        failures++;
    }
    unlink(state.socket_path);

    memset(&state, 0, sizeof(state));
    state.listen_fd = -1;
    snprintf(state.socket_path, sizeof(state.socket_path), "%s/X1", directory);
    error[0] = '\0';
    if (open_x11_listener(&state, error, sizeof(error)) != 0) {
        fprintf(out, "NEGATIVE owned_x11_endpoint: bind failed %s FAIL\n", error);
        failures++;
    } else {
        struct stat bound_before;
        struct stat bound_after;
        int has_before = lstat(state.socket_path, &bound_before) == 0;
        release_owned_socket(&state);
        int removed = lstat(state.socket_path, &bound_after) != 0 && errno == ENOENT;
        close(state.listen_fd);
        if (has_before && removed) {
            fprintf(out, "NEGATIVE owned_x11_endpoint: removed own socket PASS\n");
        } else {
            fprintf(out, "NEGATIVE owned_x11_endpoint: cleanup failed FAIL\n");
            failures++;
        }
    }
    unlink(state.socket_path);
    rmdir(directory);
    return failures;
}

static void host_emit(host_state *state, const char *line)
{
    host_emit_evidence(state->record, line);
}

void host_emit_evidence(FILE *record, const char *line)
{
    if (record != NULL) {
        fprintf(record, "%s\n", line);
        fflush(record);
    }
    printf("EVIDENCE %s\n", line);
    fflush(stdout);
}

void host_fail(const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL: ");
    vfprintf(stderr, format, args);
    fprintf(stderr, "\n");
    va_end(args);
    exit(1);
}

static const char *role_name(const x07_evidence *ev, const app_connection *connection)
{
    if (connection == &ev->source) {
        return "source-A";
    }
    if (connection == &ev->target) {
        return "target-B";
    }
    if (connection == &ev->replacement) {
        return "source-C";
    }
    return "unknown";
}

static void put_be16(FILE *file, unsigned value)
{
    unsigned char bytes[2];
    bytes[0] = (unsigned char)((value >> 8) & 0xffu);
    bytes[1] = (unsigned char)(value & 0xffu);
    if (fwrite(bytes, 1, sizeof(bytes), file) != sizeof(bytes)) {
        host_fail("short xauth write");
    }
}

static void fill_cookie(uint8_t *cookie, size_t length)
{
    size_t filled = 0;
    while (filled < length) {
        ssize_t got = getrandom(cookie + filled, length - filled, 0);
        if (got > 0) {
            filled += (size_t)got;
            continue;
        }
        if (got < 0 && errno == EINTR) {
            continue;
        }
        break;
    }
    if (filled == length) {
        return;
    }
    int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        host_fail("no OS random source for the xauth cookie: %s", strerror(errno));
    }
    while (filled < length) {
        ssize_t got = read(fd, cookie + filled, length - filled);
        if (got > 0) {
            filled += (size_t)got;
            continue;
        }
        if (got < 0 && errno == EINTR) {
            continue;
        }
        close(fd);
        host_fail("short read from /dev/urandom");
    }
    close(fd);
}

static void cookie_fingerprint(const uint8_t *cookie, size_t length, char *out, size_t capacity)
{
    uint64_t hash = 1469598103934665603ULL;
    for (size_t index = 0; index < length; index++) {
        hash ^= (uint64_t)cookie[index];
        hash *= 1099511628211ULL;
    }
    snprintf(out, capacity, "%016llx", (unsigned long long)hash);
}

static void write_xauth(const host_state *state)
{
    FILE *file = fopen(state->xauth_path, "wb");
    if (file == NULL) {
        host_fail("open xauth %s: %s", state->xauth_path, strerror(errno));
    }
    put_be16(file, 0xFFFFu);
    put_be16(file, 0u);
    put_be16(file, (unsigned)strlen(state->display_number));
    if (fwrite(state->display_number, 1, strlen(state->display_number), file) !=
        strlen(state->display_number)) {
        fclose(file);
        host_fail("short xauth display write");
    }
    put_be16(file, 18u);
    if (fwrite("MIT-MAGIC-COOKIE-1", 1, 18, file) != 18) {
        fclose(file);
        host_fail("short xauth name write");
    }
    put_be16(file, X07_HOST_COOKIE_BYTES);
    if (fwrite(state->cookie, 1, X07_HOST_COOKIE_BYTES, file) != X07_HOST_COOKIE_BYTES) {
        fclose(file);
        host_fail("short xauth cookie write");
    }
    if (fclose(file) != 0) {
        host_fail("close xauth: %s", strerror(errno));
    }
    if (chmod(state->xauth_path, 0600) != 0) {
        host_fail("chmod xauth: %s", strerror(errno));
    }
}

static uint32_t letter_keycode(char letter)
{
    switch (letter) {
    case 'q': return 24;
    case 'w': return 25;
    case 'e': return 26;
    case 'r': return 27;
    case 't': return 28;
    case 'y': return 29;
    case 'u': return 30;
    case 'i': return 31;
    case 'o': return 32;
    case 'p': return 33;
    case 'a': return 38;
    case 's': return 39;
    case 'd': return 40;
    case 'f': return 41;
    case 'g': return 42;
    case 'h': return 43;
    case 'j': return 44;
    case 'k': return 45;
    case 'l': return 46;
    case 'z': return 52;
    case 'x': return 53;
    case 'c': return 54;
    case 'v': return 55;
    case 'b': return 56;
    case 'n': return 57;
    case 'm': return 58;
    default: return 0;
    }
}

static void inject_event(host_state *state, uint32_t kind, int x, int y,
                         uint32_t keycode, uint32_t button)
{
    xsv_input input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = 1;
    input.kind = kind;
    input.x = x;
    input.y = y;
    input.keycode = keycode;
    input.button = button;
    /* The server validates SetSelectionOwner against its request clock; a
     * host wall-clock timestamp would be in the future and rejected. */
    input.time = 0;
    xsv_status status = xsv_inject_input(state->inst, &input);
    if ((int)status != 0) {
        host_fail("xsv_inject_input(kind=%u x=%d y=%d key=%u button=%u) returned %d",
                  kind, x, y, keycode, button, (int)status);
    }
}

static void type_text(host_state *state, const char *text)
{
    for (const char *p = text; *p != '\0'; p++) {
        if (*p >= 'A' && *p <= 'Z') {
            uint32_t low = letter_keycode((char)(*p - 'A' + 'a'));
            inject_event(state, XSV_INPUT_KEY_PRESS, 0, 0, 50, 0);
            inject_event(state, XSV_INPUT_KEY_PRESS, 0, 0, low, 0);
            inject_event(state, XSV_INPUT_KEY_RELEASE, 0, 0, low, 0);
            inject_event(state, XSV_INPUT_KEY_RELEASE, 0, 0, 50, 0);
            pump_ms(state, 60);
            x07_evidence_set_app_operation(state->ev);
            continue;
        }
        uint32_t keycode = 0;
        if (*p >= 'a' && *p <= 'z') {
            keycode = letter_keycode(*p);
        } else if (*p == ' ') {
            keycode = 65;
        } else if (*p >= '1' && *p <= '9') {
            keycode = (uint32_t)(10 + (*p - '1'));
        } else if (*p == '0') {
            keycode = 19;
        }
        if (keycode == 0) {
            continue;
        }
        inject_event(state, XSV_INPUT_KEY_PRESS, 0, 0, keycode, 0);
        inject_event(state, XSV_INPUT_KEY_RELEASE, 0, 0, keycode, 0);
        pump_ms(state, 60);
        x07_evidence_set_app_operation(state->ev);
    }
}

static void type_ctrl(host_state *state, uint32_t keycode)
{
    inject_event(state, XSV_INPUT_KEY_PRESS, 0, 0, 37, 0);
    inject_event(state, XSV_INPUT_KEY_PRESS, 0, 0, keycode, 0);
    inject_event(state, XSV_INPUT_KEY_RELEASE, 0, 0, keycode, 0);
    inject_event(state, XSV_INPUT_KEY_RELEASE, 0, 0, 37, 0);
    pump_ms(state, 120);
    x07_evidence_set_app_operation(state->ev);
}

static void key_backspace(host_state *state)
{
    inject_event(state, XSV_INPUT_KEY_PRESS, 0, 0, 22, 0);
    inject_event(state, XSV_INPUT_KEY_RELEASE, 0, 0, 22, 0);
    pump_ms(state, 120);
    x07_evidence_set_app_operation(state->ev);
}

static void click_at(host_state *state, int x, int y, uint32_t button)
{
    inject_event(state, XSV_INPUT_MOTION, x, y, 0, 0);
    pump_ms(state, 120);
    inject_event(state, XSV_INPUT_BUTTON_PRESS, x, y, 0, button);
    pump_ms(state, 120);
    inject_event(state, XSV_INPUT_BUTTON_RELEASE, x, y, 0, button);
    pump_ms(state, 120);
    if (button == 2) {
        x07_evidence_set_app_operation(state->ev);
    }
}

static void pump_once(host_state *state)
{
    for (int index = 0; index < 4; index++) {
        xsv_dispatch(state->inst, 8192);
    }
    for (;;) {
        xsv_event_v2 event;
        memset(&event, 0, sizeof(event));
        event.size = sizeof(event);
        event.abi_version = 2;
        xsv_status_v2 status = xsv_next_event_v2(state->inst, &event);
        if (status == XSV_V2_AGAIN) {
            break;
        }
        if (status != X07_V2_OK) {
            host_fail("xsv_next_event_v2 returned %d", (int)status);
        }
        if (event.instance_generation != 0) {
            if (state->instance_generation == 0) {
                state->instance_generation = event.instance_generation;
            } else if (state->instance_generation != event.instance_generation) {
                host_fail("event instance generation %llu differs from %llu",
                          (unsigned long long)event.instance_generation,
                          (unsigned long long)state->instance_generation);
            }
            for (int index = 0; index < state->spawn_count; index++) {
                app_connection *connection = state->spawns[index].connection;
                if (connection->valid) {
                    connection->instance_generation = state->instance_generation;
                }
            }
        }
        if (event.tag == XSV_EVENT_V2_WINDOW_REQUEST) {
            const xsv_window_request_v2 *request = &event.payload.window_request;
            xsv_window_result_v2 result;
            memset(&result, 0, sizeof(result));
            result.size = sizeof(result);
            result.abi_version = 2;
            result.decision = XSV_DECISION_ACCEPT;
            result.state_mask = request->state_mask;
            result.instance_generation = request->instance_generation;
            result.request_id = request->request_id;
            result.window_generation = request->window_generation;
            result.xid = request->xid;
            result.x = request->x;
            result.y = request->y;
            result.width = request->width;
            result.height = request->height;
            xsv_status_v2 resolve = xsv_resolve_window_v2(state->inst, &result);
            if (resolve != X07_V2_OK) {
                host_fail("xsv_resolve_window_v2(xid=0x%x) returned %d",
                          request->xid, (int)resolve);
            }
        } else if (event.tag == XSV_EVENT_V2_FRAME) {
            xsv_status_v2 done = xsv_buffer_done_v2(state->inst,
                                                   event.payload.frame.token,
                                                   XSV_BUFFER_PRESENTED, -1);
            if (done != X07_V2_OK) {
                host_fail("xsv_buffer_done_v2 returned %d", (int)done);
            }
        }
    }
}

static void accept_clients(host_state *state)
{
    for (;;) {
        int client_fd = accept(state->listen_fd, NULL, NULL);
        if (client_fd < 0) {
            if (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR) {
                return;
            }
            host_fail("accept app connection: %s", strerror(errno));
        }
        struct ucred credentials;
        socklen_t credentials_length = sizeof(credentials);
        if (getsockopt(client_fd, SOL_SOCKET, SO_PEERCRED, &credentials,
                       &credentials_length) != 0) {
            close(client_fd);
            host_fail("SO_PEERCRED app connection: %s", strerror(errno));
        }
        int flags = fcntl(client_fd, F_GETFL, 0);
        if (flags < 0 || fcntl(client_fd, F_SETFL, flags | O_NONBLOCK) != 0) {
            close(client_fd);
            host_fail("nonblocking app connection: %s", strerror(errno));
        }
        xsv_status_v2 status = xsv_adopt_client_v2(state->inst, client_fd,
                                                   XSV_CLIENT_APPLICATION);
        if (status != X07_V2_OK) {
            close(client_fd);
            host_fail("xsv_adopt_client_v2(pid=%d) returned %d",
                      (int)credentials.pid, (int)status);
        }
        if (state->adopted_count < 64) {
            state->adopted_fds[state->adopted_count++] = client_fd;
        }
        for (int index = 0; index < state->spawn_count; index++) {
            if (state->spawns[index].pid == credentials.pid) {
                app_connection *connection = state->spawns[index].connection;
                x07_evidence_set_connection(state->ev, connection,
                                            role_name(state->ev, connection),
                                            (int)credentials.pid, client_fd,
                                            state->instance_generation, 0);
                break;
            }
        }
    }
}

static void pump_ms(host_state *state, int milliseconds)
{
    int elapsed = 0;
    while (elapsed < milliseconds) {
        pump_once(state);
        struct pollfd descriptor;
        descriptor.fd = state->listen_fd;
        descriptor.events = POLLIN;
        descriptor.revents = 0;
        int ready = poll(&descriptor, 1, 10);
        if (ready > 0 && (descriptor.revents & POLLIN)) {
            accept_clients(state);
        }
        usleep(10000);
        elapsed += 20;
    }
    pump_once(state);
}

typedef struct {
    int start_ok;
    int mapped_ok;
    uint64_t xid;
    int x;
    int y;
    int width;
    int height;
    char display[32];
    char text[X07_HOST_TEXT_BYTES];
    int changed_events;
    int key_events;
} editor_log;

static void parse_editor_log(const char *path, pid_t pid, const char *title,
                             editor_log *log)
{
    memset(log, 0, sizeof(*log));
    FILE *file = fopen(path, "r");
    if (file == NULL) {
        return;
    }
    char want_pid[64];
    snprintf(want_pid, sizeof(want_pid), "\"pid\":%d", (int)pid);
    char want_title[256];
    snprintf(want_title, sizeof(want_title), "\"title\":\"%s\"", title);
    char line[4096];
    while (fgets(line, sizeof(line), file) != NULL) {
        if (strstr(line, "\"event\":\"start\"") != NULL) {
            if (strstr(line, want_pid) != NULL && strstr(line, want_title) != NULL) {
                log->start_ok = 1;
            }
        } else if (strstr(line, "\"event\":\"mapped\"") != NULL) {
            const char *display = strstr(line, "\"display\":\"");
            if (display != NULL) {
                display += strlen("\"display\":\"");
                const char *end = strchr(display, '"');
                if (end != NULL && (size_t)(end - display) < sizeof(log->display)) {
                    memcpy(log->display, display, (size_t)(end - display));
                    log->display[end - display] = '\0';
                }
            }
            const char *xid = strstr(line, "\"xid\":");
            if (xid != NULL) {
                unsigned long parsed_xid = 0;
                int x = 0;
                int y = 0;
                int width = 0;
                int height = 0;
                if (sscanf(xid, "\"xid\":%lu,\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d",
                           &parsed_xid, &x, &y, &width, &height) == 5 &&
                    parsed_xid != 0 && width > 0 && height > 0) {
                    log->mapped_ok = 1;
                    log->xid = (uint64_t)parsed_xid;
                    log->x = x;
                    log->y = y;
                    log->width = width;
                    log->height = height;
                }
            }
        } else if (strstr(line, "\"event\":\"changed\"") != NULL) {
            log->changed_events++;
            const char *text = strstr(line, "\"text\":\"");
            if (text != NULL) {
                text += strlen("\"text\":\"");
                const char *end = strchr(text, '"');
                if (end != NULL) {
                    size_t length = (size_t)(end - text);
                    if (length >= sizeof(log->text)) {
                        length = sizeof(log->text) - 1;
                    }
                    memcpy(log->text, text, length);
                    log->text[length] = '\0';
                }
            }
        } else if (strstr(line, "\"event\":\"key\"") != NULL) {
            log->key_events++;
        }
    }
    fclose(file);
}

static void spawn_editor(host_state *state, app_connection *connection,
                         const char *title, const char *log_name, int x, int y,
                         pid_t *out_pid, char *out_log_path, size_t out_log_path_size)
{
    char log_path[512];
    snprintf(log_path, sizeof(log_path), "%s/%s", state->workdir, log_name);
    unlink(log_path);
    pid_t pid = fork();
    if (pid < 0) {
        host_fail("fork editor %s: %s", title, strerror(errno));
    }
    if (pid == 0) {
        char x_arg[16];
        char y_arg[16];
        snprintf(x_arg, sizeof(x_arg), "%d", x);
        snprintf(y_arg, sizeof(y_arg), "%d", y);
        setenv("DISPLAY", state->display, 1);
        setenv("XAUTHORITY", state->xauth_path, 1);
        char *args[16];
        int count = 0;
        args[count++] = state->editor_path;
        args[count++] = "--log";
        args[count++] = log_path;
        args[count++] = "--title";
        args[count++] = (char *)title;
        args[count++] = "--initial";
        args[count++] = "";
        args[count++] = "--x";
        args[count++] = x_arg;
        args[count++] = "--y";
        args[count++] = y_arg;
        args[count++] = "--exit-after-ms";
        args[count++] = "120000";
        args[count] = NULL;
        execv(state->editor_path, args);
        dprintf(STDERR_FILENO, "exec %s: %s\n", state->editor_path, strerror(errno));
        _exit(127);
    }
    if (state->spawn_count < 4) {
        state->spawns[state->spawn_count].pid = pid;
        state->spawns[state->spawn_count].connection = connection;
        state->spawn_count++;
    }
    if (state->child_count < 4) {
        state->children[state->child_count++] = pid;
    }
    if (out_pid != NULL) {
        *out_pid = pid;
    }
    if (out_log_path != NULL && out_log_path_size > 0) {
        snprintf(out_log_path, out_log_path_size, "%s", log_path);
    }
}

static editor_log wait_for_app(host_state *state, app_connection *connection,
                               pid_t pid, const char *title, const char *log_path,
                               int timeout_ms)
{
    editor_log log;
    for (int elapsed = 0; elapsed < timeout_ms; elapsed += 100) {
        pump_ms(state, 100);
        parse_editor_log(log_path, pid, title, &log);
        if (log.start_ok && log.mapped_ok &&
            strcmp(log.display, state->display) == 0 &&
            connection->valid && connection->authenticated &&
            connection->fd_count > 0 && connection->instance_generation != 0) {
            return log;
        }
    }
    host_fail("application %s (pid %d) did not map an authenticated window on %s",
              title, (int)pid, state->display);
    return log;
}

static void read_app_text(const char *log_path, pid_t pid, const char *title,
                          char *out, size_t out_capacity)
{
    editor_log log;
    parse_editor_log(log_path, pid, title, &log);
    if (!log.start_ok || !log.mapped_ok) {
        host_fail("application %s log is incomplete", title);
    }
    snprintf(out, out_capacity, "%s", log.text);
}

static void expect_text(const char *label, const char *log_path, pid_t pid,
                        const char *title, const char *expected)
{
    char text[X07_HOST_TEXT_BYTES];
    read_app_text(log_path, pid, title, text, sizeof(text));
    if (strcmp(text, expected) != 0) {
        host_fail("%s: application %s shows \"%s\", expected \"%s\"",
                  label, title, text, expected);
    }
}

static void kill_child(host_state *state, pid_t pid)
{
    if (pid <= 0) {
        return;
    }
    (void)state;
    if (kill(pid, SIGKILL) != 0 && errno != ESRCH) {
        host_fail("kill editor pid %d: %s", (int)pid, strerror(errno));
    }
    int status = 0;
    while (waitpid(pid, &status, 0) < 0) {
        if (errno == EINTR) {
            continue;
        }
        host_fail("waitpid editor pid %d: %s", (int)pid, strerror(errno));
    }
}

static void resolve_editor_path(const char *requested, char *out, size_t out_capacity)
{
    if (requested != NULL && requested[0] != '\0') {
        if (realpath(requested, out) == NULL) {
            host_fail("editor path %s: %s", requested, strerror(errno));
        }
        return;
    }
    char self[512];
    ssize_t length = readlink("/proc/self/exe", self, sizeof(self) - 1);
    if (length <= 0 || (size_t)length >= sizeof(self)) {
        host_fail("resolve /proc/self/exe: %s", strerror(errno));
    }
    self[length] = '\0';
    char *slash = strrchr(self, '/');
    if (slash == NULL) {
        host_fail("unexpected executable path %s", self);
    }
    *slash = '\0';
    if (snprintf(out, out_capacity, "%s/editor", self) >= (int)out_capacity) {
        host_fail("editor path too long");
    }
    if (access(out, X_OK) != 0) {
        host_fail("editor binary %s missing (run make first)", out);
    }
}

static void parse_display(const char *display, char *number, size_t capacity)
{
    if (display == NULL || display[0] != ':') {
        host_fail("display \"%s\" must have the form :N", display ? display : "");
    }
    const char *start = display + 1;
    if (*start == '\0') {
        host_fail("display \"%s\" has no number", display);
    }
    for (const char *p = start; *p != '\0'; p++) {
        if (*p < '0' || *p > '9') {
            host_fail("display \"%s\" has non-numeric characters", display);
        }
    }
    if (strlen(start) >= capacity) {
        host_fail("display number too long");
    }
    snprintf(number, capacity, "%s", start);
}

static void emit_connection_record(host_state *state, const char *kind,
                                   const app_connection *connection,
                                   const char *display)
{
    char line[4096];
    int offset = snprintf(line, sizeof(line),
                          "{\"kind\":\"connection\",\"role\":\"%s\","
                          "\"pid\":%d,\"fd_count\":%d,\"fds\":[",
                          connection->role, connection->pid, connection->fd_count);
    for (int index = 0; index < connection->fd_count && index < 8; index++) {
        offset += snprintf(line + offset, sizeof(line) - (size_t)offset,
                           "%s%d", index == 0 ? "" : ",", connection->fds[index]);
    }
    snprintf(line + offset, sizeof(line) - (size_t)offset,
             "],\"authenticated\":%s,\"instance_generation\":%llu,"
             "\"display\":\"%s\",\"window_xid\":%llu,\"window_xid_valid\":%s,"
             "\"window\":[%d,%d,%d,%d],\"visible_text\":%s,\"text\":\"%s\"}",
             connection->authenticated ? "true" : "false",
             (unsigned long long)connection->instance_generation, display,
             (unsigned long long)connection->window_xid,
             connection->window_xid_valid ? "true" : "false",
             connection->window_x, connection->window_y,
             connection->window_width, connection->window_height,
             connection->visible_text ? "true" : "false", connection->text);
    host_emit(state, line);
    (void)kind;
}

static void fill_connection_from_log(host_state *state, app_connection *connection,
                                     pid_t pid, const char *title, const char *log_path)
{
    editor_log log;
    parse_editor_log(log_path, pid, title, &log);
    if (!log.start_ok || !log.mapped_ok) {
        host_fail("application %s has no mapped window", title);
    }
    if (strcmp(log.display, state->display) != 0) {
        host_fail("application %s reports display %s, expected %s",
                  title, log.display, state->display);
    }
    if (connection->instance_generation != state->instance_generation) {
        host_fail("application %s generation %llu differs from instance %llu",
                  title, (unsigned long long)connection->instance_generation,
                  (unsigned long long)state->instance_generation);
    }
    connection->window_xid_valid = log.xid != 0;
    connection->window_xid = log.xid;
    connection->window_x = log.x;
    connection->window_y = log.y;
    connection->window_width = log.width;
    connection->window_height = log.height;
    x07_evidence_set_app_text(state->ev, connection, log.text);
}

static void run_fixture(host_state *state)
{
    x07_evidence *evidence = state->ev;
    x07_evidence_init(evidence);
    host_identity_collect(&evidence->identity);
    evidence->deployment_identity_present = 1;
    if (!evidence->identity.complete) {
        host_fail("deployment identity incomplete: %s", evidence->identity.error);
    }
    char identity_line[4096];
    host_identity_json(&evidence->identity, identity_line, sizeof(identity_line));
    host_emit(state, identity_line);

    if (mkdir(state->workdir, 0777) != 0 && errno != EEXIST) {
        host_fail("mkdir workdir %s: %s", state->workdir, strerror(errno));
    }
    snprintf(state->xauth_path, sizeof(state->xauth_path), "%s/xauth", state->workdir);
    fill_cookie(state->cookie, sizeof(state->cookie));
    cookie_fingerprint(state->cookie, sizeof(state->cookie),
                       state->cookie_id, sizeof(state->cookie_id));
    write_xauth(state);

    evidence->endpoint_present = 1;
    snprintf(evidence->endpoint_kind, sizeof(evidence->endpoint_kind), "x11_socket");
    snprintf(evidence->endpoint_socket, sizeof(evidence->endpoint_socket), "%s",
             state->socket_path);
    snprintf(evidence->endpoint_display, sizeof(evidence->endpoint_display), "%s",
             state->display);
    snprintf(evidence->endpoint_cookie_id, sizeof(evidence->endpoint_cookie_id), "%s",
             state->cookie_id);
    snprintf(evidence->endpoint_xauth, sizeof(evidence->endpoint_xauth), "%.255s",
             state->xauth_path);
    char endpoint_line[1024];
    snprintf(endpoint_line, sizeof(endpoint_line),
             "{\"kind\":\"endpoint\",\"endpoint_kind\":\"%s\",\"socket\":\"%s\","
             "\"display\":\"%s\",\"cookie_id\":\"%s\",\"xauth\":\"%s\","
             "\"authenticated\":true}",
             evidence->endpoint_kind, evidence->endpoint_socket,
             evidence->endpoint_display, evidence->endpoint_cookie_id,
             evidence->endpoint_xauth);
    host_emit(state, endpoint_line);

    evidence->abi_version_v1 = xsv_abi_version();
    evidence->abi_version_v2 = xsv_abi_version_v2();
    if (evidence->abi_version_v1 != 1u || evidence->abi_version_v2 != 2u) {
        host_fail("unexpected ABI versions v1=%u v2=%u",
                  (unsigned)evidence->abi_version_v1,
                  (unsigned)evidence->abi_version_v2);
    }
    evidence->enabled_profiles = X07_HOST_ENABLED_PROFILES;

    xsv_config_v2 config;
    memset(&config, 0, sizeof(config));
    config.size = sizeof(config);
    config.abi_version = 2;
    config.root_width = X07_HOST_ROOT_WIDTH;
    config.root_height = X07_HOST_ROOT_HEIGHT;
    config.max_clients = 16;
    config.max_windows = 256;
    config.max_pixmaps = 256;
    config.max_bytes = 16777216;
    config.max_pending_events = 256;
    config.max_fds = 64;
    config.max_xwm_resources = 64;
    config.max_request_units = 4096;
    config.max_output_bytes = 262144;
    config.max_queued_input = 64;
    config.cookie_len = X07_HOST_COOKIE_BYTES;
    config.cookie = state->cookie;
    config.enabled_profiles = X07_HOST_ENABLED_PROFILES;
    config.max_buffer_bytes = 16777216;
    xsv_status_v2 created = xsv_create_v2(&config, &state->inst);
    if (created != X07_V2_OK) {
        host_fail("xsv_create_v2 returned %d", (int)created);
    }

    char listener_error[512] = "";
    if (open_x11_listener(state, listener_error, sizeof(listener_error)) != 0) {
        host_fail("%s", listener_error);
    }

    inject_event(state, XSV_INPUT_ACTIVATE, 100, 80, 0, 0);
    pump_ms(state, 200);

    /* Source A: type and copy to CLIPBOARD, then select different PRIMARY text. */
    pid_t source_pid = 0;
    char source_log[512];
    spawn_editor(state, &evidence->source, "source-A", "editor-source.log", 40, 40,
                 &source_pid, source_log, sizeof(source_log));
    wait_for_app(state, &evidence->source, source_pid, "source-A", source_log, 10000);
    pump_ms(state, 500);
    click_at(state, 120, 100, 1);
    type_text(state, X07_HOST_CLIPBOARD_TEXT);
    type_ctrl(state, 38);
    type_ctrl(state, 54);
    pump_ms(state, 800);
    expect_text("source clipboard copy", source_log, source_pid, "source-A",
                X07_HOST_CLIPBOARD_TEXT);
    evidence->clipboard_copy_present = 1;
    snprintf(evidence->clipboard_copy_source, sizeof(evidence->clipboard_copy_source),
             "source-A");
    snprintf(evidence->clipboard_copy_text, sizeof(evidence->clipboard_copy_text), "%s",
             X07_HOST_CLIPBOARD_TEXT);

    type_ctrl(state, 38);
    key_backspace(state);
    pump_ms(state, 300);
    type_text(state, X07_HOST_PRIMARY_TEXT);
    type_ctrl(state, 38);
    pump_ms(state, 800);
    expect_text("source primary selection", source_log, source_pid, "source-A",
                X07_HOST_PRIMARY_TEXT);
    evidence->primary_copy_present = 1;
    snprintf(evidence->primary_copy_source, sizeof(evidence->primary_copy_source),
             "source-A");
    snprintf(evidence->primary_copy_text, sizeof(evidence->primary_copy_text), "%s",
             X07_HOST_PRIMARY_TEXT);

    /* Target B: middle-click pastes PRIMARY, then Ctrl+V pastes CLIPBOARD. */
    pid_t target_pid = 0;
    char target_log[512];
    spawn_editor(state, &evidence->target, "target-B", "editor-target.log", 520, 40,
                 &target_pid, target_log, sizeof(target_log));
    wait_for_app(state, &evidence->target, target_pid, "target-B", target_log, 10000);
    pump_ms(state, 1000);
    click_at(state, 600, 100, 1);
    pump_ms(state, 600);
    click_at(state, 600, 100, 2);
    pump_ms(state, 1500);
    expect_text("target primary paste", target_log, target_pid, "target-B",
                X07_HOST_PRIMARY_TEXT);
    evidence->primary_paste_present = 1;
    snprintf(evidence->primary_paste_target, sizeof(evidence->primary_paste_target),
             "target-B");
    evidence->primary_paste_match = 1;

    type_ctrl(state, 38);
    key_backspace(state);
    pump_ms(state, 500);
    type_ctrl(state, 55);
    pump_ms(state, 1500);
    expect_text("target clipboard paste", target_log, target_pid, "target-B",
                X07_HOST_CLIPBOARD_TEXT);
    evidence->clipboard_paste_present = 1;
    snprintf(evidence->clipboard_paste_target, sizeof(evidence->clipboard_paste_target),
             "target-B");
    evidence->clipboard_paste_match = 1;

    /* Close the source, then copy different text from a new source. */
    kill_child(state, source_pid);
    evidence->source_closed = 1;
    pump_ms(state, 800);

    pid_t replacement_pid = 0;
    char replacement_log[512];
    spawn_editor(state, &evidence->replacement, "source-C", "editor-source-c.log",
                 40, 420, &replacement_pid, replacement_log, sizeof(replacement_log));
    wait_for_app(state, &evidence->replacement, replacement_pid, "source-C",
                 replacement_log, 10000);
    pump_ms(state, 500);
    click_at(state, 120, 480, 1);
    type_text(state, X07_HOST_SWITCH_TEXT);
    type_ctrl(state, 38);
    type_ctrl(state, 54);
    pump_ms(state, 800);
    expect_text("new source clipboard copy", replacement_log, replacement_pid,
                "source-C", X07_HOST_SWITCH_TEXT);
    evidence->source_switch_present = 1;
    snprintf(evidence->old_source_text, sizeof(evidence->old_source_text), "%s",
             X07_HOST_CLIPBOARD_TEXT);
    snprintf(evidence->new_source_text, sizeof(evidence->new_source_text), "%s",
             X07_HOST_SWITCH_TEXT);

    click_at(state, 600, 100, 1);
    pump_ms(state, 600);
    type_ctrl(state, 38);
    key_backspace(state);
    pump_ms(state, 500);
    type_ctrl(state, 55);
    pump_ms(state, 1500);
    char after_switch[X07_HOST_TEXT_BYTES];
    read_app_text(target_log, target_pid, "target-B", after_switch, sizeof(after_switch));
    if (strcmp(after_switch, X07_HOST_SWITCH_TEXT) != 0 ||
        strstr(after_switch, X07_HOST_CLIPBOARD_TEXT) != NULL) {
        host_fail("target after source switch shows \"%s\", expected only \"%s\"",
                  after_switch, X07_HOST_SWITCH_TEXT);
    }
    snprintf(evidence->target_text_after_switch,
             sizeof(evidence->target_text_after_switch), "%s", after_switch);
    evidence->switch_target_only_new = 1;

    fill_connection_from_log(state, &evidence->source, source_pid, "source-A",
                             source_log);
    fill_connection_from_log(state, &evidence->target, target_pid, "target-B",
                             target_log);
    fill_connection_from_log(state, &evidence->replacement, replacement_pid,
                             "source-C", replacement_log);
    if (evidence->source.pid == evidence->target.pid ||
        evidence->source.pid == evidence->replacement.pid ||
        evidence->target.pid == evidence->replacement.pid) {
        host_fail("application pid collision between source, target and replacement");
    }
    evidence->instance_present = 1;
    evidence->instance_generation = state->instance_generation;
    if (!x07_evidence_same_instance(evidence)) {
        host_fail("application connections are not on the single X instance");
    }

    kill_child(state, target_pid);
    kill_child(state, replacement_pid);
    xsv_stop(state->inst);
    if (xsv_destroy(state->inst) != XSV_OK) {
        host_fail("xsv_destroy failed");
    }
    state->inst = NULL;
    for (int index = 0; index < state->adopted_count; index++) {
        close(state->adopted_fds[index]);
    }
    state->adopted_count = 0;
    close(state->listen_fd);
    state->listen_fd = -1;
    release_owned_socket(state);

    char line[4096];
    snprintf(line, sizeof(line),
             "{\"kind\":\"instance\",\"abi_version_v1\":%u,\"abi_version_v2\":%u,"
             "\"enabled_profiles\":%llu,\"instance_generation\":%llu,"
             "\"x11_entry\":\"%s\"}",
             (unsigned)evidence->abi_version_v1,
             (unsigned)evidence->abi_version_v2,
             (unsigned long long)evidence->enabled_profiles,
             (unsigned long long)evidence->instance_generation,
             evidence->endpoint_kind);
    host_emit(state, line);
    emit_connection_record(state, "source", &evidence->source, state->display);
    emit_connection_record(state, "target", &evidence->target, state->display);
    emit_connection_record(state, "replacement", &evidence->replacement,
                           state->display);

    snprintf(line, sizeof(line),
             "{\"kind\":\"copy\",\"selection\":\"CLIPBOARD\",\"source\":\"%s\","
             "\"text\":\"%s\"}",
             evidence->clipboard_copy_source, evidence->clipboard_copy_text);
    host_emit(state, line);
    snprintf(line, sizeof(line),
             "{\"kind\":\"paste\",\"selection\":\"CLIPBOARD\",\"target\":\"%s\","
             "\"expected\":\"%s\",\"actual\":\"%s\",\"match\":%s}",
             evidence->clipboard_paste_target, evidence->clipboard_copy_text,
             X07_HOST_CLIPBOARD_TEXT,
             evidence->clipboard_paste_match ? "true" : "false");
    host_emit(state, line);
    snprintf(line, sizeof(line),
             "{\"kind\":\"copy\",\"selection\":\"PRIMARY\",\"source\":\"%s\","
             "\"text\":\"%s\"}",
             evidence->primary_copy_source, evidence->primary_copy_text);
    host_emit(state, line);
    snprintf(line, sizeof(line),
             "{\"kind\":\"paste\",\"selection\":\"PRIMARY\",\"target\":\"%s\","
             "\"expected\":\"%s\",\"actual\":\"%s\",\"match\":%s}",
             evidence->primary_paste_target, evidence->primary_copy_text,
             X07_HOST_PRIMARY_TEXT,
             evidence->primary_paste_match ? "true" : "false");
    host_emit(state, line);
    snprintf(line, sizeof(line),
             "{\"kind\":\"source_switch\",\"old_source\":\"source-A\","
             "\"new_source\":\"source-C\",\"source_closed\":%s,"
             "\"old_source_text\":\"%s\",\"new_source_text\":\"%s\","
             "\"target_text_after_switch\":\"%s\",\"target_only_new\":%s}",
             evidence->source_closed ? "true" : "false",
             evidence->old_source_text, evidence->new_source_text,
             evidence->target_text_after_switch,
             evidence->switch_target_only_new ? "true" : "false");
    host_emit(state, line);
    snprintf(line, sizeof(line),
             "{\"kind\":\"application_operations\",\"records\":%d,"
             "\"wire_probe_only\":%s}",
             evidence->app_operation_records,
             evidence->wire_probe_only ? "true" : "false");
    host_emit(state, line);

    char evidence_json[16384];
    x07_evidence_json(evidence, evidence_json, sizeof(evidence_json));
    host_emit(state, evidence_json);

    int confirmed = x07_evidence_confirmed(evidence);
    snprintf(line, sizeof(line),
             "{\"kind\":\"summary\",\"complete\":%s,\"same_instance\":%s,"
             "\"app_operation_records\":%d,\"wire_probe_only\":%s}",
             confirmed ? "true" : "false",
             x07_evidence_same_instance(evidence) ? "true" : "false",
             evidence->app_operation_records,
             evidence->wire_probe_only ? "true" : "false");
    host_emit(state, line);
    if (!confirmed) {
        host_fail("evidence validator rejected the X07 fixture run");
    }
}

int main(int argc, char **argv)
{
    const char *record_path = NULL;
    const char *workdir = "/tmp/x07-host-fixture";
    const char *display = ":77";
    const char *editor = NULL;
    int self_test = 0;
    for (int index = 1; index < argc; index++) {
        if (strcmp(argv[index], "--self-test-negatives") == 0) {
            self_test = 1;
        } else if (strcmp(argv[index], "--record") == 0 && index + 1 < argc) {
            record_path = argv[++index];
        } else if (strcmp(argv[index], "--workdir") == 0 && index + 1 < argc) {
            workdir = argv[++index];
        } else if (strcmp(argv[index], "--display") == 0 && index + 1 < argc) {
            display = argv[++index];
        } else if (strcmp(argv[index], "--editor") == 0 && index + 1 < argc) {
            editor = argv[++index];
        } else if (strcmp(argv[index], "--help") == 0) {
            printf("usage: %s [--workdir DIR] [--display :N] [--editor PATH] "
                   "[--record PATH] [--self-test-negatives]\n", argv[0]);
            return 0;
        } else {
            fprintf(stderr, "unknown argument: %s\n", argv[index]);
            return 2;
        }
    }
    if (self_test) {
        int failures = x07_evidence_self_test_negatives(stdout);
        failures += self_test_socket_endpoints(stdout);
        if (failures != 0) {
            fprintf(stderr, "FAIL: %d negative self-test failures\n", failures);
            return 1;
        }
        printf("PASS x07-host negatives\n");
        return 0;
    }

    signal(SIGPIPE, SIG_IGN);
    host_state state;
    memset(&state, 0, sizeof(state));
    cleanup_state = &state;
    atexit(release_owned_socket_at_exit);
    x07_evidence evidence;
    state.ev = &evidence;
    state.listen_fd = -1;
    snprintf(state.display, sizeof(state.display), "%s", display);
    parse_display(display, state.display_number, sizeof(state.display_number));
    snprintf(state.socket_path, sizeof(state.socket_path), "/tmp/.X11-unix/X%s",
             state.display_number);
    snprintf(state.workdir, sizeof(state.workdir), "%s", workdir);
    resolve_editor_path(editor, state.editor_path, sizeof(state.editor_path));
    if (record_path != NULL) {
        mkdir(state.workdir, 0777);
        state.record = fopen(record_path, "w");
        if (state.record == NULL) {
            host_fail("open record %s: %s", record_path, strerror(errno));
        }
    }
    run_fixture(&state);
    if (state.record != NULL) {
        fclose(state.record);
    }
    printf("PASS x07-host\n");
    return 0;
}
