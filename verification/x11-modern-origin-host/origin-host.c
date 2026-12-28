/*
 * Standalone X11 connection-origin host fixture for TC-V2-ORIGIN D/U.
 *
 * The fixture links only the installed /usr/lib/libxserver.so and includes
 * the installed /usr/include/libxserver/libxserver.h.  It never reads the
 * build tree and does not use wlroots, Seatloom or Xlib: it creates one ABI v2
 * instance with core_modern | present_software (mask 0x9), exposes one real
 * xauth-authenticated X11 socket entry, adopts application connections with
 * xsv_adopt_application_ref_v2, and dequeues every event with
 * xsv_next_event_origin_v2 so the D/U evidence carries the fixed origin.
 *
 * The two real applications are supervised GTK3 X11 editors.  Each has a
 * fixture-only startup identifier (not a Session launch_id and not a
 * GetLaunch request), its process identity, authenticated peer and connection
 * reference.  The fixture proves real input arrival, real frame presentation,
 * close/restart through the original entry, and unchanged attribution for the
 * surviving application.
 */
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <linux/uinput.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/random.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#include <libxserver.h>
#include <drm_fourcc.h>
#include <xf86drm.h>

#include "evidence.h"
#include "origin-host.h"
#include "origin-kms.h"

/* The installed v2 header masks the zero-status enumerator; 0 is the v2 OK
 * status on the candidate package (XSV_V2_AGAIN is 1). */
#define ORIGIN_V2_OK 0u
#define ORIGIN_HOST_ROOT_WIDTH 1024u
#define ORIGIN_HOST_ROOT_HEIGHT 768u
#define ORIGIN_HOST_TEXT_A "alpha origin"
#define ORIGIN_HOST_TEXT_B "bravo origin"
#define ORIGIN_HOST_TEXT_RESTART "charlie origin"

typedef struct {
    pid_t pid;
    origin_connection *connection;
} spawned_app;

typedef struct {
    xsv_instance *inst;
    origin_evidence *ev;
    int listen_fd;
    int socket_owned;
    dev_t socket_dev;
    ino_t socket_ino;
    char display[32];
    char display_number[16];
    char socket_path[108];
    uint8_t cookie[ORIGIN_HOST_COOKIE_BYTES];
    char cookie_id[32];
    char xauth_path[ORIGIN_HOST_PATH_BYTES * 2];
    char workdir[ORIGIN_HOST_PATH_BYTES];
    char editor_path[ORIGIN_HOST_PATH_BYTES];
    FILE *record;
    uint64_t instance_generation;
    spawned_app spawns[8];
    int spawn_count;
    int adopted_fds[64];
    int adopted_count;
    pid_t children[8];
    int child_count;

    /* Real Linux input acquisition and the host-input v2 submission path. */
    int input_keyboard_fd;
    int input_keyboard_event_fd;
    char input_keyboard_name[ORIGIN_HOST_NAME_BYTES];
    char input_keyboard_event[ORIGIN_HOST_PATH_BYTES];
    int input_pointer_fd;
    int input_pointer_event_fd;
    char input_pointer_name[ORIGIN_HOST_NAME_BYTES];
    char input_pointer_event[ORIGIN_HOST_PATH_BYTES];
    int32_t pointer_x;
    int32_t pointer_y;
    int32_t pending_abs_x;
    int32_t pending_abs_y;
    int pending_abs_valid;
    int pending_button;
    int pending_button_valid;
    int input_ready;
    uint64_t input_evdev_sequence;
    uint64_t input_submit_sequence;
    uint64_t input_arrival_sequence;
    uint64_t pending_abs_first_seq;
    uint64_t pending_abs_last_seq;
    uint64_t pending_button_seq;
    uint64_t pending_syn_seq;
    uint64_t last_keyboard_seq;

    /* Direct KMS scanout authority for the physical presentation chain. */
    char card_path[ORIGIN_HOST_PATH_BYTES];
    origin_kms *output;
    int output_ready;
    uint32_t *output_canvas;
    uint32_t output_width;
    uint32_t output_height;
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
    host_state *state = cleanup_state;
    if (state == NULL) {
        return;
    }
    if (state->output != NULL) {
        origin_kms_close(state->output);
        state->output = NULL;
    }
    free(state->output_canvas);
    state->output_canvas = NULL;
    if (state->input_keyboard_event_fd >= 0) {
        close(state->input_keyboard_event_fd);
        state->input_keyboard_event_fd = -1;
    }
    if (state->input_pointer_event_fd >= 0) {
        close(state->input_pointer_event_fd);
        state->input_pointer_event_fd = -1;
    }
    if (state->input_keyboard_fd >= 0) {
        ioctl(state->input_keyboard_fd, UI_DEV_DESTROY);
        close(state->input_keyboard_fd);
        state->input_keyboard_fd = -1;
    }
    if (state->input_pointer_fd >= 0) {
        ioctl(state->input_pointer_fd, UI_DEV_DESTROY);
        close(state->input_pointer_fd);
        state->input_pointer_fd = -1;
    }
    release_owned_socket(state);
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
    char directory[] = "/tmp/origin-socket-test-XXXXXX";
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

static void cookie_fingerprint(const uint8_t *cookie, size_t length, char *out,
                               size_t capacity)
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
    put_be16(file, ORIGIN_HOST_COOKIE_BYTES);
    if (fwrite(state->cookie, 1, ORIGIN_HOST_COOKIE_BYTES, file) !=
        ORIGIN_HOST_COOKIE_BYTES) {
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

static uint64_t monotonic_ms(void)
{
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (uint64_t)now.tv_sec * 1000U + (uint64_t)(now.tv_nsec / 1000000U);
}

static int find_input_event_node(const char *device_name, char *out,
                                 size_t out_capacity)
{
    for (int index = 0; index < 64; index++) {
        char sysfs_path[256];
        snprintf(sysfs_path, sizeof(sysfs_path),
                 "/sys/class/input/event%d/device/name", index);
        FILE *file = fopen(sysfs_path, "r");
        if (file == NULL) {
            continue;
        }
        char line[128];
        int read_ok = fgets(line, sizeof(line), file) != NULL;
        fclose(file);
        if (!read_ok) {
            continue;
        }
        line[strcspn(line, "\r\n")] = '\0';
        if (strcmp(line, device_name) != 0) {
            continue;
        }
        if (snprintf(out, out_capacity, "/dev/input/event%d", index) >=
            (int)out_capacity) {
            return -1;
        }
        return 0;
    }
    return -1;
}

static void create_virtual_input_device(host_state *state, const char *label,
                                        int pointer, int *out_fd,
                                        int *out_event_fd, char *out_name,
                                        size_t name_capacity, char *out_event,
                                        size_t event_capacity)
{
    (void)state;
    char name[UINPUT_MAX_NAME_SIZE];
    snprintf(name, sizeof(name), "luwe-origin-%s-%d", label, (int)getpid());
    int fd = open("/dev/uinput", O_WRONLY | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) {
        host_fail("open /dev/uinput for real %s input device: %s", label,
                  strerror(errno));
    }
    if (ioctl(fd, UI_SET_EVBIT, EV_KEY) != 0) {
        host_fail("uinput %s EV_KEY: %s", label, strerror(errno));
    }
    if (pointer) {
        if (ioctl(fd, UI_SET_EVBIT, EV_ABS) != 0 ||
            ioctl(fd, UI_SET_ABSBIT, ABS_X) != 0 ||
            ioctl(fd, UI_SET_ABSBIT, ABS_Y) != 0 ||
            ioctl(fd, UI_SET_KEYBIT, BTN_LEFT) != 0) {
            host_fail("uinput pointer capabilities: %s", strerror(errno));
        }
    } else {
        for (unsigned code = 1; code < 256; code++) {
            if (ioctl(fd, UI_SET_KEYBIT, code) != 0) {
                host_fail("uinput keyboard key bit %u: %s", code, strerror(errno));
            }
        }
    }
    struct uinput_user_dev device;
    memset(&device, 0, sizeof(device));
    snprintf(device.name, sizeof(device.name), "%s", name);
    device.id.bustype = BUS_USB;
    device.id.vendor = 0x1d6b;
    device.id.product = pointer ? 0x0002 : 0x0001;
    device.id.version = 1;
    if (pointer) {
        device.absmin[ABS_X] = 0;
        device.absmax[ABS_X] = ORIGIN_HOST_ROOT_WIDTH - 1;
        device.absmin[ABS_Y] = 0;
        device.absmax[ABS_Y] = ORIGIN_HOST_ROOT_HEIGHT - 1;
    }
    if (write(fd, &device, sizeof(device)) != (ssize_t)sizeof(device)) {
        host_fail("uinput %s setup write: %s", label, strerror(errno));
    }
    if (ioctl(fd, UI_DEV_CREATE) != 0) {
        host_fail("uinput %s UI_DEV_CREATE: %s", label, strerror(errno));
    }
    for (int attempt = 0; attempt < 200; attempt++) {
        if (find_input_event_node(name, out_event, event_capacity) == 0) {
            int event_fd = open(out_event, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
            if (event_fd >= 0) {
                snprintf(out_name, name_capacity, "%s", name);
                *out_fd = fd;
                *out_event_fd = event_fd;
                return;
            }
        }
        usleep(10000);
    }
    ioctl(fd, UI_DEV_DESTROY);
    close(fd);
    host_fail("uinput %s event node did not appear under /dev/input", label);
}

static void emit_evdev_event(int fd, uint16_t type, uint16_t code, int32_t value)
{
    struct input_event event;
    memset(&event, 0, sizeof(event));
    event.type = type;
    event.code = code;
    event.value = value;
    ssize_t written;
    do {
        written = write(fd, &event, sizeof(event));
    } while (written < 0 && errno == EINTR);
    if (written != (ssize_t)sizeof(event)) {
        host_fail("write evdev event: %s", strerror(errno));
    }
}

static void emit_evdev_key(host_state *state, int pointer, uint16_t code,
                           int32_t value)
{
    int fd = pointer ? state->input_pointer_fd : state->input_keyboard_fd;
    emit_evdev_event(fd, EV_KEY, code, value);
    emit_evdev_event(fd, EV_SYN, SYN_REPORT, 0);
}

static int32_t clamp_coordinate(int32_t value, int32_t maximum)
{
    if (value < 0) {
        return 0;
    }
    if (value >= maximum) {
        return maximum - 1;
    }
    return value;
}

static void record_evdev_sample(host_state *state, int pointer,
                                const struct input_event *event)
{
    origin_evidence *evidence = state->ev;
    evidence->input_evdev_raw_events++;
    uint64_t sequence = ++state->input_evdev_sequence;
    const char *device = pointer ? state->input_pointer_name
                                 : state->input_keyboard_name;
    const char *event_node = pointer ? state->input_pointer_event
                                     : state->input_keyboard_event;
    if (evidence->input_evdev_count < ORIGIN_HOST_INPUT_RECORD_LIMIT) {
        origin_input_evdev_record *record =
            &evidence->input_evdev[evidence->input_evdev_count++];
        memset(record, 0, sizeof(*record));
        record->sequence = sequence;
        record->pointer = pointer;
        record->device_id = pointer ? 5u : 4u;
        snprintf(record->device, sizeof(record->device), "%s", device);
        snprintf(record->event_node, sizeof(record->event_node), "%s",
                 event_node);
        record->type = event->type;
        record->code = event->code;
        record->value = event->value;
        char line[1024];
        snprintf(line, sizeof(line),
                 "{\"kind\":\"input_evdev\",\"sequence\":%llu,"
                 "\"pointer\":%s,\"device_id\":%u,\"device\":\"%s\","
                 "\"event_node\":\"%s\",\"type\":%u,\"code\":%u,"
                 "\"value\":%d,\"provenance\":\"uinput\"}",
                 (unsigned long long)sequence, pointer ? "true" : "false",
                 record->device_id, record->device, record->event_node,
                 (unsigned)event->type, (unsigned)event->code, event->value);
        host_emit(state, line);
    }
    if (!pointer && event->type == EV_KEY) {
        state->last_keyboard_seq = sequence;
    }
    if (pointer) {
        if (event->type == EV_ABS) {
            if (state->pending_abs_first_seq == 0) {
                state->pending_abs_first_seq = sequence;
            }
            state->pending_abs_last_seq = sequence;
        } else if (event->type == EV_KEY && event->code == BTN_LEFT) {
            state->pending_button_seq = sequence;
        } else if (event->type == EV_SYN && event->code == SYN_REPORT) {
            state->pending_syn_seq = sequence;
        }
    }
}

static void record_input_grant(host_state *state, uint64_t sequence,
                               uint32_t device_id, uint32_t detail,
                               const char *device, const char *event_node)
{
    origin_evidence *evidence = state->ev;
    evidence->input_granted_devices++;
    if (evidence->input_grant_count >= ORIGIN_HOST_INPUT_GRANT_LIMIT) {
        host_fail("too many input grant originals");
    }
    origin_input_grant_record *record =
        &evidence->input_grants[evidence->input_grant_count++];
    memset(record, 0, sizeof(*record));
    record->sequence = sequence;
    record->device_id = device_id;
    record->detail = detail;
    snprintf(record->device, sizeof(record->device), "%s", device);
    snprintf(record->event_node, sizeof(record->event_node), "%s", event_node);
    snprintf(record->source, sizeof(record->source), "%s",
             ORIGIN_HOST_INPUT_SOURCE);
    snprintf(record->provenance, sizeof(record->provenance), "%s",
             evidence->input_provenance);
    char line[1024];
    snprintf(line, sizeof(line),
             "{\"kind\":\"input_grant\",\"sequence\":%llu,\"device_id\":%u,"
             "\"detail\":%u,\"device\":\"%s\",\"event_node\":\"%s\","
             "\"source\":\"%s\",\"provenance\":\"%s\"}",
             (unsigned long long)sequence, device_id, detail, record->device,
             record->event_node, record->source, record->provenance);
    host_emit(state, line);
}

static uint64_t submit_host_input_record(host_state *state,
                                         origin_connection *connection,
                                         uint32_t kind, uint32_t device_id,
                                         int32_t root_x, int32_t root_y,
                                         uint32_t detail, uint64_t evdev_first,
                                         uint64_t evdev_last)
{
    xsv_host_input_v2 input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = 2;
    input.kind = kind;
    input.device_id = device_id;
    input.time_ms = monotonic_ms();
    input.root_x = root_x;
    input.root_y = root_y;
    input.detail = detail;
    input.reserved = 0;
    input.delta = 0;
    xsv_status status = xsv_submit_host_input_v2(state->inst, &input, NULL);
    if ((int)status != 0) {
        host_fail("xsv_submit_host_input_v2(kind=%u device=%u x=%d y=%d "
                  "detail=%u) returned %d",
                  kind, device_id, root_x, root_y, detail, (int)status);
    }
    state->ev->input_host_input_records++;
    if (connection != NULL) {
        connection->input_host_records++;
    }
    uint64_t sequence = ++state->input_submit_sequence;
    origin_evidence *evidence = state->ev;
    if (evidence->input_submit_count < ORIGIN_HOST_INPUT_RECORD_LIMIT) {
        origin_input_submit_record *record =
            &evidence->input_submits[evidence->input_submit_count++];
        memset(record, 0, sizeof(*record));
        record->sequence = sequence;
        record->evdev_first = evdev_first;
        record->evdev_last = evdev_last;
        record->kind = kind;
        record->device_id = device_id;
        record->root_x = root_x;
        record->root_y = root_y;
        record->detail = detail;
        record->time_ms = input.time_ms;
        if (connection != NULL) {
            record->has_target = 1;
            snprintf(record->target_role, sizeof(record->target_role), "%s",
                     connection->role);
            record->target_pid = connection->pid;
            record->target_connection_ref = connection->connection_ref;
        }
        char line[1024];
        snprintf(line, sizeof(line),
                 "{\"kind\":\"input_host_submit\",\"sequence\":%llu,"
                 "\"host_kind\":%u,\"device_id\":%u,\"root_x\":%d,"
                 "\"root_y\":%d,\"detail\":%u,\"time_ms\":%llu,"
                 "\"evdev_first\":%llu,\"evdev_last\":%llu,"
                 "\"has_target\":%s,\"target_role\":\"%s\","
                 "\"target_pid\":%d,\"target_connection_ref\":%llu,"
                 "\"provenance\":\"uinput\"}",
                 (unsigned long long)sequence, kind, device_id, root_x, root_y,
                 detail, (unsigned long long)input.time_ms,
                 (unsigned long long)evdev_first,
                 (unsigned long long)evdev_last,
                 record->has_target ? "true" : "false", record->target_role,
                 record->target_pid,
                 (unsigned long long)record->target_connection_ref);
        host_emit(state, line);
    }
    return sequence;
}

static void process_evdev_event(host_state *state, origin_connection *connection,
                                const struct input_event *event, int pointer)
{
    if (event->type == EV_SYN && event->code == SYN_REPORT) {
        if (!pointer) {
            return;
        }
        if (state->pending_abs_valid) {
            state->pointer_x =
                clamp_coordinate(state->pending_abs_x, ORIGIN_HOST_ROOT_WIDTH);
            state->pointer_y =
                clamp_coordinate(state->pending_abs_y, ORIGIN_HOST_ROOT_HEIGHT);
            submit_host_input_record(state, connection, XSV_HOST_INPUT_KIND_MOTION,
                                     5, state->pointer_x, state->pointer_y, 0,
                                     state->pending_abs_first_seq,
                                     state->pending_syn_seq);
            state->pending_abs_valid = 0;
            state->pending_abs_first_seq = 0;
            state->pending_abs_last_seq = 0;
        }
        if (state->pending_button_valid) {
            uint32_t kind = state->pending_button
                                ? XSV_HOST_INPUT_KIND_BUTTON_PRESS
                                : XSV_HOST_INPUT_KIND_BUTTON_RELEASE;
            submit_host_input_record(state, connection, kind, 5, state->pointer_x,
                                     state->pointer_y, 1,
                                     state->pending_button_seq,
                                     state->pending_syn_seq);
            state->pending_button_valid = 0;
            state->pending_button_seq = 0;
        }
        state->pending_syn_seq = 0;
        return;
    }
    if (!pointer) {
        if (event->type != EV_KEY) {
            return;
        }
        uint32_t kind = event->value ? XSV_HOST_INPUT_KIND_KEY_PRESS
                                     : XSV_HOST_INPUT_KIND_KEY_RELEASE;
        uint32_t keycode = (uint32_t)event->code + 8u;
        state->ev->input_evdev_key_events++;
        connection->input_evdev_events++;
        submit_host_input_record(state, connection, kind, 4, 0, 0, keycode,
                                 state->last_keyboard_seq,
                                 state->last_keyboard_seq);
        return;
    }
    if (event->type == EV_ABS) {
        state->ev->input_evdev_pointer_events++;
        connection->input_evdev_events++;
        if (event->code == ABS_X) {
            state->pending_abs_x = event->value;
            state->pending_abs_valid = 1;
        } else if (event->code == ABS_Y) {
            state->pending_abs_y = event->value;
            state->pending_abs_valid = 1;
        }
    } else if (event->type == EV_KEY && event->code == BTN_LEFT) {
        state->ev->input_evdev_pointer_events++;
        connection->input_evdev_events++;
        state->pending_button = event->value ? 1 : 0;
        state->pending_button_valid = 1;
    }
}

static void acquire_evdev_events(host_state *state,
                                 origin_connection *connection, int timeout_ms)
{
    int elapsed = 0;
    int saw_syn = 0;
    while (elapsed < timeout_ms && !saw_syn) {
        struct pollfd descriptors[2];
        descriptors[0].fd = state->input_keyboard_event_fd;
        descriptors[0].events = POLLIN;
        descriptors[0].revents = 0;
        descriptors[1].fd = state->input_pointer_event_fd;
        descriptors[1].events = POLLIN;
        descriptors[1].revents = 0;
        int ready = poll(descriptors, 2, 10);
        if (ready > 0) {
            for (int index = 0; index < 2; index++) {
                if ((descriptors[index].revents & POLLIN) == 0) {
                    continue;
                }
                for (;;) {
                    struct input_event event;
                    ssize_t got =
                        read(descriptors[index].fd, &event, sizeof(event));
                    if (got < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
                        break;
                    }
                    if (got < 0 && errno == EINTR) {
                        continue;
                    }
                    if (got != (ssize_t)sizeof(event)) {
                        host_fail("read evdev event: %s", strerror(errno));
                    }
                    record_evdev_sample(state, index == 1, &event);
                    process_evdev_event(state, connection, &event, index == 1);
                    if (event.type == EV_SYN && event.code == SYN_REPORT) {
                        saw_syn = 1;
                    }
                }
            }
        }
        if (!saw_syn) {
            usleep(10000);
        }
        elapsed += 20;
    }
    if (!saw_syn) {
        host_fail("real input event did not complete with SYN_REPORT");
    }
}

static void inject_event(host_state *state, uint32_t kind, int x, int y,
                         uint32_t keycode, uint32_t button)
{
    if (kind != XSV_INPUT_ACTIVATE && state->ev != NULL) {
        state->ev->input_injected_events++;
    }
    xsv_input input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = 1;
    input.kind = kind;
    input.x = x;
    input.y = y;
    input.keycode = keycode;
    input.button = button;
    /* Seat activation is a control operation, not a key or pointer event.
     * The server validates request-clock state against the host clock. */
    input.time = 0;
    xsv_status status = xsv_inject_input(state->inst, &input);
    if ((int)status != 0) {
        host_fail("xsv_inject_input(kind=%u x=%d y=%d key=%u button=%u) returned %d",
                  kind, x, y, keycode, button, (int)status);
    }
}

static uint16_t text_evdev_keycode(char character)
{
    static const uint16_t letters[26] = {
        KEY_A, KEY_B, KEY_C, KEY_D, KEY_E, KEY_F, KEY_G, KEY_H, KEY_I,
        KEY_J, KEY_K, KEY_L, KEY_M, KEY_N, KEY_O, KEY_P, KEY_Q, KEY_R,
        KEY_S, KEY_T, KEY_U, KEY_V, KEY_W, KEY_X, KEY_Y, KEY_Z};
    if (character >= 'a' && character <= 'z') {
        return letters[character - 'a'];
    }
    if (character == ' ') {
        return KEY_SPACE;
    }
    if (character >= '1' && character <= '9') {
        return (uint16_t)(KEY_1 + (character - '1'));
    }
    if (character == '0') {
        return KEY_0;
    }
    return 0;
}

static void type_text(host_state *state, origin_connection *connection,
                      const char *text)
{
    for (const char *p = text; *p != '\0'; p++) {
        uint16_t keycode = text_evdev_keycode(*p);
        if (keycode == 0) {
            continue;
        }
        emit_evdev_key(state, 0, keycode, 1);
        acquire_evdev_events(state, connection, 300);
        pump_ms(state, 40);
        emit_evdev_key(state, 0, keycode, 0);
        acquire_evdev_events(state, connection, 300);
        pump_ms(state, 40);
        origin_evidence_set_app_operation(state->ev);
        connection->key_events++;
    }
    connection->input_completed = 1;
}

static void click_at(host_state *state, origin_connection *connection, int x,
                     int y, uint32_t button)
{
    (void)button;
    emit_evdev_event(state->input_pointer_fd, EV_ABS, ABS_X, x);
    emit_evdev_event(state->input_pointer_fd, EV_ABS, ABS_Y, y);
    emit_evdev_event(state->input_pointer_fd, EV_SYN, SYN_REPORT, 0);
    acquire_evdev_events(state, connection, 300);
    pump_ms(state, 80);
    emit_evdev_key(state, 1, BTN_LEFT, 1);
    acquire_evdev_events(state, connection, 300);
    pump_ms(state, 80);
    emit_evdev_key(state, 1, BTN_LEFT, 0);
    acquire_evdev_events(state, connection, 300);
    pump_ms(state, 80);
    origin_evidence_set_app_operation(state->ev);
}

static void setup_input_devices(host_state *state)
{
    create_virtual_input_device(state, "keyboard", 0, &state->input_keyboard_fd,
                                &state->input_keyboard_event_fd,
                                state->input_keyboard_name,
                                sizeof(state->input_keyboard_name),
                                state->input_keyboard_event,
                                sizeof(state->input_keyboard_event));
    create_virtual_input_device(state, "pointer", 1, &state->input_pointer_fd,
                                &state->input_pointer_event_fd,
                                state->input_pointer_name,
                                sizeof(state->input_pointer_name),
                                state->input_pointer_event,
                                sizeof(state->input_pointer_event));
    state->input_ready = 1;
    snprintf(state->ev->input_source_kind, sizeof(state->ev->input_source_kind),
             "%s", ORIGIN_HOST_INPUT_SOURCE);
    state->ev->input_device_present = 1;
    snprintf(state->ev->input_keyboard_device,
             sizeof(state->ev->input_keyboard_device), "%s",
             state->input_keyboard_name);
    snprintf(state->ev->input_pointer_device,
             sizeof(state->ev->input_pointer_device), "%s",
             state->input_pointer_name);
    snprintf(state->ev->input_provenance, sizeof(state->ev->input_provenance),
             "%s", "uinput");
    char line[1024];
    snprintf(line, sizeof(line),
             "{\"kind\":\"input_source\",\"source\":\"%s\","
             "\"keyboard_device\":\"%s\",\"keyboard_event\":\"%s\","
             "\"pointer_device\":\"%s\",\"pointer_event\":\"%s\","
             "\"provenance\":\"uinput\",\"uinput_path\":\"/dev/uinput\"}",
             ORIGIN_HOST_INPUT_SOURCE, state->input_keyboard_name,
             state->input_keyboard_event, state->input_pointer_name,
             state->input_pointer_event);
    host_emit(state, line);
}

static void grant_host_input_devices(host_state *state)
{
    uint64_t sequence =
        submit_host_input_record(state, NULL, XSV_HOST_INPUT_KIND_GRANT_DEVICE,
                                 4, 0, 0, 2, 0, 0);
    record_input_grant(state, sequence, 4, 2, state->input_keyboard_name,
                       state->input_keyboard_event);
    sequence =
        submit_host_input_record(state, NULL, XSV_HOST_INPUT_KIND_GRANT_DEVICE,
                                 5, 0, 0, 1 | 8 | 16, 0, 0);
    record_input_grant(state, sequence, 5, 1 | 8 | 16,
                       state->input_pointer_name, state->input_pointer_event);
    pump_ms(state, 100);
}

static origin_connection *find_connection_by_ref(host_state *state, uint64_t ref)
{
    if (ref == 0) {
        return NULL;
    }
    for (int index = 0; index < state->spawn_count; index++) {
        origin_connection *connection = state->spawns[index].connection;
        if (connection != NULL && connection->valid &&
            connection->connection_ref == ref) {
            return connection;
        }
    }
    return NULL;
}

static uint64_t frame_pixel_digest(const xsv_frame_descriptor_v2 *frame)
{
    if (frame->pixels == NULL || frame->byte_len == 0) {
        return 0;
    }
    uint64_t hash = 1469598103934665603ULL;
    for (uint64_t index = 0; index < frame->byte_len; index++) {
        hash ^= (uint64_t)frame->pixels[index];
        hash *= 1099511628211ULL;
    }
    return hash;
}

static void emit_origin_event(host_state *state, const xsv_event_v2 *event,
                              const xsv_event_origin_v2 *origin, int presented)
{
    char line[1024];
    snprintf(line, sizeof(line),
             "{\"kind\":\"origin_dequeue\",\"tag\":%u,\"sequence\":%llu,"
             "\"request_id\":%llu,\"object_id\":%llu,\"object_generation\":%llu,"
             "\"frame_sequence\":%llu,\"xid\":%u,\"status\":%u,\"payload_size\":%u,"
             "\"window_generation\":%llu,\"window_owner_ref\":%llu,"
             "\"request_client_ref\":%llu,\"presented\":%s}",
             event->tag, (unsigned long long)event->sequence,
             (unsigned long long)event->request_id,
             (unsigned long long)event->object_id,
             (unsigned long long)event->object_generation,
             (unsigned long long)event->frame_sequence, event->xid, event->status,
             event->payload_size,
             (unsigned long long)origin->window_generation,
             (unsigned long long)origin->window_owner_ref,
             (unsigned long long)origin->request_client_ref,
             presented ? "true" : "false");
    host_emit(state, line);
}

static void associate_origin(host_state *state, const xsv_event_v2 *event,
                             const xsv_event_origin_v2 *origin, int presented,
                             uint64_t frame_digest)
{
    origin_connection *connection =
        find_connection_by_ref(state, origin->window_owner_ref);
    if (connection == NULL) {
        return;
    }
    if (event->tag == XSV_EVENT_V2_SURFACE_UPSERT) {
        connection->surface_upsert_origin_present = 1;
        connection->surface_upsert_owner_ref = origin->window_owner_ref;
        connection->surface_upsert_request_ref = origin->request_client_ref;
        connection->window_generation = origin->window_generation;
        connection->window_generation_present = origin->window_generation != 0;
        if (event->xid != 0) {
            connection->window_xid = event->xid;
            connection->window_xid_valid = 1;
        }
        state->ev->surface_upsert_origin_records++;
    } else if (event->tag == XSV_EVENT_V2_FRAME) {
        const xsv_frame_descriptor_v2 *frame = &event->payload.frame;
        connection->frame_origin_present = 1;
        connection->frame_owner_ref = origin->window_owner_ref;
        connection->frame_request_ref = origin->request_client_ref;
        connection->frame_window_generation = origin->window_generation;
        connection->frame_presented_ok = presented;
        if (connection->input_completed) {
            connection->frame_presented_after_input = presented;
        }
        connection->frame_token = frame->token;
        connection->frame_pixel_digest = frame_digest;
        connection->frame_width = frame->width;
        connection->frame_height = frame->height;
        connection->frame_format = frame->format;
        connection->frame_stride = frame->stride_bytes;
        connection->frame_byte_len = frame->byte_len;
        if (presented && !connection->frame_output_authority_present) {
            state->ev->output_lease_only_frames++;
        }
        if (event->xid != 0) {
            connection->window_xid = event->xid;
            connection->window_xid_valid = 1;
        }
        state->ev->frame_origin_records++;
    } else if (event->tag == XSV_EVENT_V2_SURFACE_DESTROY) {
        connection->destroy_origin_present = 1;
        connection->destroy_owner_ref = origin->window_owner_ref;
        connection->destroy_request_ref = origin->request_client_ref;
        connection->destroy_window_generation = origin->window_generation;
        state->ev->surface_destroy_origin_records++;
    }
}

static void setup_output_path(host_state *state)
{
    char error[512];
    uint32_t width = 0;
    uint32_t height = 0;
    state->output = origin_kms_open(state->card_path, &width, &height, error,
                                    sizeof(error));
    if (state->output == NULL) {
        host_fail("open KMS output %s for physical presentation: %s",
                  state->card_path, error);
    }
    state->output_width = width;
    state->output_height = height;
    state->output_canvas =
        calloc((size_t)width * (size_t)height, sizeof(uint32_t));
    if (state->output_canvas == NULL) {
        host_fail("allocate %ux%u scanout canvas: %s", width, height,
                  strerror(errno));
    }
    state->output_ready = 1;
    state->ev->output_path_present = 1;
    snprintf(state->ev->output_path_kind, sizeof(state->ev->output_path_kind),
             "%s", ORIGIN_HOST_OUTPUT_PATH);
    snprintf(state->ev->output_card_path, sizeof(state->ev->output_card_path),
             "%s", state->card_path);
    state->ev->output_generation = 1;
    char line[1024];
    snprintf(line, sizeof(line),
             "{\"kind\":\"output_path\",\"path\":\"%s\",\"card\":\"%s\","
             "\"width\":%u,\"height\":%u,\"output_generation\":%u}",
             ORIGIN_HOST_OUTPUT_PATH, state->card_path, width, height, 1u);
    host_emit(state, line);
}

static void present_frame_to_output(host_state *state,
                                    origin_connection *connection,
                                    const xsv_event_v2 *event,
                                    const xsv_event_origin_v2 *origin,
                                    const xsv_frame_descriptor_v2 *frame,
                                    uint64_t digest, int *presented_out)
{
    *presented_out = 0;
    connection->frame_output_authority_present = 0;
    if (!state->output_ready || state->output == NULL) {
        host_fail("FRAME token %llu arrived without a real KMS output path",
                  (unsigned long long)frame->token);
    }
    if (frame->width == 0 || frame->height == 0 ||
        frame->stride_bytes < frame->width * 4u ||
        frame->byte_len < (uint64_t)frame->stride_bytes * frame->height ||
        frame->pixels == NULL) {
        host_fail("FRAME token %llu has an invalid pixel layout",
                  (unsigned long long)frame->token);
    }
    if (frame->format != XSV_FORMAT_V2_BGRX8888 &&
        frame->format != XSV_FORMAT_V2_ARGB8888) {
        host_fail("FRAME token %llu uses format %u unsupported by KMS scanout",
                  (unsigned long long)frame->token, frame->format);
    }
    if (frame->width > state->output_width ||
        frame->height > state->output_height) {
        host_fail("FRAME token %llu (%ux%u) exceeds the %ux%u output",
                  (unsigned long long)frame->token, frame->width, frame->height,
                  state->output_width, state->output_height);
    }
    int x = connection->window_x;
    int y = connection->window_y;
    if (x < 0) {
        x = 0;
    }
    if (y < 0) {
        y = 0;
    }
    if ((uint32_t)x + frame->width > state->output_width) {
        x = (int)(state->output_width - frame->width);
    }
    if ((uint32_t)y + frame->height > state->output_height) {
        y = (int)(state->output_height - frame->height);
    }
    for (uint32_t row = 0; row < frame->height; row++) {
        uint8_t *destination =
            (uint8_t *)state->output_canvas +
            ((size_t)(y + (int)row) * state->output_width + (size_t)x) * 4u;
        const uint8_t *source =
            frame->pixels + (size_t)row * (size_t)frame->stride_bytes;
        memcpy(destination, source, (size_t)frame->width * 4u);
    }
    origin_kms_outcome outcome;
    memset(&outcome, 0, sizeof(outcome));
    char error[512];
    if (origin_kms_present(state->output, (const uint8_t *)state->output_canvas,
                           state->output_width, state->output_height,
                           state->output_width * 4u, DRM_FORMAT_XRGB8888,
                           &outcome, error, sizeof(error)) != 0) {
        host_fail("KMS presentation of FRAME token %llu failed: %s",
                  (unsigned long long)frame->token, error);
    }
    if (outcome.flip_result != ORIGIN_HOST_FLIP_SUCCESS ||
        outcome.commit_sequence == 0 || !outcome.has_vblank ||
        outcome.vblank_sequence == 0 || !outcome.has_time ||
        outcome.monotonic_time_ns == 0 || outcome.output_generation == 0 ||
        outcome.output_id[0] == '\0') {
        host_fail("KMS presentation of FRAME token %llu returned incomplete "
                  "physical output authority",
                  (unsigned long long)frame->token);
    }
    connection->frame_output_authority_present = 1;
    snprintf(connection->frame_output_id, sizeof(connection->frame_output_id),
             "%s", outcome.output_id);
    connection->frame_output_generation = outcome.output_generation;
    connection->frame_output_commit_sequence = outcome.commit_sequence;
    connection->frame_output_flip_result = outcome.flip_result;
    connection->frame_output_vblank_sequence = outcome.vblank_sequence;
    connection->frame_output_monotonic_ns = outcome.monotonic_time_ns;
    connection->frame_output_token = frame->token;
    connection->frame_output_pixel_digest = digest;
    connection->frame_output_owner_ref = origin->window_owner_ref;
    connection->frame_output_window_generation = origin->window_generation;
    connection->frame_output_instance_generation = event->instance_generation;
    connection->frame_output_object_id = event->object_id;
    connection->frame_output_object_generation = event->object_generation;
    connection->frame_output_frame_sequence = event->frame_sequence;
    state->ev->output_authority_records++;
    state->ev->output_presented_frames++;
    if (outcome.out_fence_supported) {
        state->ev->output_out_fence_supported = 1;
        state->ev->output_out_fence_frames++;
        if (outcome.out_fence_fd_received) {
            state->ev->output_out_fence_received++;
        }
        if (outcome.out_fence_fd_closed) {
            state->ev->output_out_fence_closed++;
        }
    }
    if (state->ev->output_fd_count_initial == 0) {
        state->ev->output_fd_count_initial = outcome.fd_count_before;
    }
    state->ev->output_fd_count_last = outcome.fd_count_after;
    if (outcome.fd_count_after > state->ev->output_fd_count_high) {
        state->ev->output_fd_count_high = outcome.fd_count_after;
    }
    if (outcome.fd_count_after > outcome.fd_count_before ||
        (outcome.out_fence_fd_received && !outcome.out_fence_fd_closed)) {
        state->ev->output_fd_leaks++;
    }
    snprintf(state->ev->output_id, sizeof(state->ev->output_id), "%s",
             outcome.output_id);
    state->ev->output_generation = outcome.output_generation;
    char line[2048];
    snprintf(line, sizeof(line),
             "{\"kind\":\"output_authority\",\"path\":\"%s\","
             "\"source_key\":\"frame\",\"output_id\":\"%s\","
             "\"output_generation\":%llu,\"commit_sequence\":%llu,"
             "\"flip_result\":%d,\"vblank_sequence\":%llu,"
             "\"monotonic_time_ns\":%llu,\"frame_token\":%llu,"
             "\"pixel_digest\":%llu,\"owner_ref\":%llu,"
             "\"window_generation\":%llu,\"instance_generation\":%llu,"
             "\"object_id\":%llu,\"object_generation\":%llu,"
             "\"frame_sequence\":%llu,\"out_fence_supported\":%s,"
             "\"out_fence_requested\":%s,\"out_fence_fd_received\":%s,"
             "\"out_fence_fd_closed\":%s,\"fd_count_before\":%d,"
             "\"fd_count_after\":%d}",
             ORIGIN_HOST_OUTPUT_PATH, outcome.output_id,
             (unsigned long long)outcome.output_generation,
             (unsigned long long)outcome.commit_sequence,
             outcome.flip_result,
             (unsigned long long)outcome.vblank_sequence,
             (unsigned long long)outcome.monotonic_time_ns,
             (unsigned long long)frame->token,
             (unsigned long long)digest,
             (unsigned long long)origin->window_owner_ref,
             (unsigned long long)origin->window_generation,
             (unsigned long long)event->instance_generation,
             (unsigned long long)event->object_id,
             (unsigned long long)event->object_generation,
             (unsigned long long)event->frame_sequence,
             outcome.out_fence_supported ? "true" : "false",
             outcome.out_fence_requested ? "true" : "false",
             outcome.out_fence_fd_received ? "true" : "false",
             outcome.out_fence_fd_closed ? "true" : "false",
             outcome.fd_count_before, outcome.fd_count_after);
    host_emit(state, line);
    *presented_out = 1;
}

static void pump_once(host_state *state)
{
    for (int index = 0; index < 4; index++) {
        xsv_dispatch(state->inst, 8192);
    }
    for (;;) {
        xsv_event_v2 event;
        xsv_event_origin_v2 origin;
        memset(&event, 0, sizeof(event));
        memset(&origin, 0, sizeof(origin));
        event.size = sizeof(event);
        event.abi_version = 2;
        origin.size = sizeof(origin);
        origin.abi_version = 2;
        xsv_status_v2 status =
            xsv_next_event_origin_v2(state->inst, &event, &origin);
        if (status == XSV_V2_AGAIN) {
            break;
        }
        if (status != ORIGIN_V2_OK) {
            host_fail("xsv_next_event_origin_v2 returned %d", (int)status);
        }
        state->ev->origin_dequeue_records++;
        if (event.instance_generation != 0) {
            if (state->instance_generation == 0) {
                state->instance_generation = event.instance_generation;
            } else if (state->instance_generation != event.instance_generation) {
                host_fail("event instance generation %llu differs from %llu",
                          (unsigned long long)event.instance_generation,
                          (unsigned long long)state->instance_generation);
            }
        }
        int presented = 0;
        uint64_t digest = 0;
        if (event.tag == XSV_EVENT_V2_WINDOW_REQUEST) {
            state->ev->window_request_origin_records++;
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
            if (resolve != ORIGIN_V2_OK) {
                host_fail("xsv_resolve_window_v2(xid=0x%x) returned %d",
                          request->xid, (int)resolve);
            }
        } else if (event.tag == XSV_EVENT_V2_FRAME) {
            digest = frame_pixel_digest(&event.payload.frame);
            origin_connection *connection =
                find_connection_by_ref(state, origin.window_owner_ref);
            if (connection == NULL) {
                host_fail("FRAME token %llu has no matching connection owner ref %llu",
                          (unsigned long long)event.payload.frame.token,
                          (unsigned long long)origin.window_owner_ref);
            }
            present_frame_to_output(state, connection, &event, &origin,
                                    &event.payload.frame, digest, &presented);
            xsv_status_v2 done = xsv_buffer_done_v2(
                state->inst, event.payload.frame.token, XSV_BUFFER_PRESENTED, -1);
            if (done != ORIGIN_V2_OK) {
                host_fail("xsv_buffer_done_v2 returned %d", (int)done);
            }
        }
        emit_origin_event(state, &event, &origin, presented);
        associate_origin(state, &event, &origin, presented, digest);
    }
}

static xsv_client_ref_v2 make_ref(const origin_connection *connection)
{
    xsv_client_ref_v2 ref;
    memset(&ref, 0, sizeof(ref));
    ref.size = sizeof(ref);
    ref.abi_version = 2;
    ref.instance_generation = connection->instance_generation;
    ref.connection_ref = connection->connection_ref;
    return ref;
}

static int query_ref_state(xsv_instance *instance, const origin_connection *connection)
{
    xsv_client_ref_v2 ref = make_ref(connection);
    return (int)xsv_client_ref_state_v2(instance, &ref);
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
        xsv_client_ref_v2 ref;
        memset(&ref, 0, sizeof(ref));
        ref.size = sizeof(ref);
        ref.abi_version = 2;
        xsv_status_v2 status =
            xsv_adopt_application_ref_v2(state->inst, client_fd, &ref);
        if (status != ORIGIN_V2_OK) {
            close(client_fd);
            host_fail("xsv_adopt_application_ref_v2(pid=%d) returned %d",
                      (int)credentials.pid, (int)status);
        }
        if (ref.connection_ref == 0) {
            host_fail("adopted connection ref is zero");
        }
        if (state->adopted_count < 64) {
            state->adopted_fds[state->adopted_count++] = client_fd;
        }
        for (int index = 0; index < state->spawn_count; index++) {
            if (state->spawns[index].pid != credentials.pid) {
                continue;
            }
            origin_connection *connection = state->spawns[index].connection;
            if (connection->valid) {
                host_fail("application pid %d opened a second X11 connection",
                          (int)credentials.pid);
            }
            origin_evidence_set_connection(
                state->ev, connection, connection->role, connection->startup_id,
                (int)credentials.pid, client_fd, ref.instance_generation,
                ref.connection_ref);
            int before = (int)xsv_client_ref_state_v2(state->inst, &ref);
            if (before != (int)XSV_V2_AGAIN) {
                host_fail("new connection ref state %d before Setup, expected AGAIN",
                          before);
            }
            connection->ref_state_before_setup = before;
            if (state->instance_generation == 0) {
                state->instance_generation = ref.instance_generation;
            } else if (state->instance_generation != ref.instance_generation) {
                host_fail("adopted instance generation %llu differs from %llu",
                          (unsigned long long)ref.instance_generation,
                          (unsigned long long)state->instance_generation);
            }
            break;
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

#define EDITOR_LOG_ARRIVAL_LIMIT 512

typedef struct {
    int pointer;
    int motion;
    int press;
    uint32_t button;
    uint32_t keyval;
    int root_x;
    int root_y;
    char name[32];
} editor_log_arrival;

typedef struct {
    int start_ok;
    int mapped_ok;
    uint64_t xid;
    int x;
    int y;
    int width;
    int height;
    char display[32];
    char text[ORIGIN_HOST_TEXT_BYTES];
    int changed_events;
    int key_events;
    int arrival_count;
    editor_log_arrival arrivals[EDITOR_LOG_ARRIVAL_LIMIT];
} editor_log;

static void extract_json_string(const char *line, const char *key, char *out,
                                size_t capacity)
{
    out[0] = '\0';
    const char *value = strstr(line, key);
    if (value == NULL) {
        return;
    }
    value += strlen(key);
    const char *end = strchr(value, '"');
    if (end == NULL) {
        return;
    }
    size_t length = (size_t)(end - value);
    if (length >= capacity) {
        length = capacity - 1;
    }
    memcpy(out, value, length);
    out[length] = '\0';
}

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
            if (log->arrival_count < EDITOR_LOG_ARRIVAL_LIMIT) {
                editor_log_arrival *arrival =
                    &log->arrivals[log->arrival_count++];
                memset(arrival, 0, sizeof(*arrival));
                arrival->press = strstr(line, "\"state\":\"press\"") != NULL;
                const char *keyval = strstr(line, "\"keyval\":");
                if (keyval != NULL) {
                    unsigned parsed = 0;
                    if (sscanf(keyval, "\"keyval\":%u", &parsed) == 1) {
                        arrival->keyval = parsed;
                    }
                }
                extract_json_string(line, "\"name\":\"", arrival->name,
                                    sizeof(arrival->name));
            }
        } else if (strstr(line, "\"event\":\"pointer_motion\"") != NULL) {
            if (log->arrival_count < EDITOR_LOG_ARRIVAL_LIMIT) {
                editor_log_arrival *arrival =
                    &log->arrivals[log->arrival_count++];
                memset(arrival, 0, sizeof(*arrival));
                arrival->pointer = 1;
                arrival->motion = 1;
                const char *root_x = strstr(line, "\"root_x\":");
                if (root_x != NULL) {
                    sscanf(root_x, "\"root_x\":%d", &arrival->root_x);
                }
                const char *root_y = strstr(line, "\"root_y\":");
                if (root_y != NULL) {
                    sscanf(root_y, "\"root_y\":%d", &arrival->root_y);
                }
                snprintf(arrival->name, sizeof(arrival->name), "%s", "motion");
            }
        } else if (strstr(line, "\"event\":\"pointer\"") != NULL) {
            if (log->arrival_count < EDITOR_LOG_ARRIVAL_LIMIT) {
                editor_log_arrival *arrival =
                    &log->arrivals[log->arrival_count++];
                memset(arrival, 0, sizeof(*arrival));
                arrival->pointer = 1;
                arrival->press = strstr(line, "\"state\":\"press\"") != NULL;
                const char *button = strstr(line, "\"button\":");
                if (button != NULL) {
                    unsigned parsed = 0;
                    if (sscanf(button, "\"button\":%u", &parsed) == 1) {
                        arrival->button = parsed;
                    }
                }
                const char *root_x = strstr(line, "\"root_x\":");
                if (root_x != NULL) {
                    sscanf(root_x, "\"root_x\":%d", &arrival->root_x);
                }
                const char *root_y = strstr(line, "\"root_y\":");
                if (root_y != NULL) {
                    sscanf(root_y, "\"root_y\":%d", &arrival->root_y);
                }
                snprintf(arrival->name, sizeof(arrival->name), "%s", "button");
            }
        }
    }
    fclose(file);
}

static void spawn_editor(host_state *state, origin_connection *connection,
                         const char *title, const char *log_name, int x, int y,
                         pid_t *out_pid, char *out_log_path, size_t out_log_path_size)
{
    if (connection != NULL) {
        connection->window_x = x;
        connection->window_y = y;
    }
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
        setenv("NO_AT_BRIDGE", "1", 1);
        setenv("GTK_A11Y", "none", 1);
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
    if (state->spawn_count < 8) {
        state->spawns[state->spawn_count].pid = pid;
        state->spawns[state->spawn_count].connection = connection;
        state->spawn_count++;
    }
    if (state->child_count < 8) {
        state->children[state->child_count++] = pid;
    }
    if (out_pid != NULL) {
        *out_pid = pid;
    }
    if (out_log_path != NULL && out_log_path_size > 0) {
        snprintf(out_log_path, out_log_path_size, "%s", log_path);
    }
}

static void wait_for_app(host_state *state, origin_connection *connection,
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
            connection->fd_count > 0 && connection->connection_ref != 0 &&
            connection->instance_generation != 0) {
            if (!connection->window_xid_valid) {
                connection->window_xid = log.xid;
                connection->window_xid_valid = 1;
            } else if (connection->window_xid != log.xid) {
                host_fail("application %s mapped xid 0x%llx but origin carried 0x%llx",
                          title, (unsigned long long)log.xid,
                          (unsigned long long)connection->window_xid);
            }
            int active = query_ref_state(state->inst, connection);
            if (active != (int)ORIGIN_V2_OK) {
                host_fail("application %s ref state %d after Setup, expected OK",
                          title, active);
            }
            connection->ref_state_active = active;
            return;
        }
    }
    host_fail("application %s (pid %d) did not map an authenticated window on %s",
              title, (int)pid, state->display);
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
    char text[ORIGIN_HOST_TEXT_BYTES];
    read_app_text(log_path, pid, title, text, sizeof(text));
    if (strcmp(text, expected) != 0) {
        host_fail("%s: application %s shows \"%s\", expected \"%s\"",
                  label, title, text, expected);
    }
}

static void close_child(host_state *state, pid_t pid)
{
    if (pid <= 0) {
        return;
    }
    (void)state;
    if (kill(pid, SIGTERM) != 0 && errno != ESRCH) {
        host_fail("kill editor pid %d: %s", (int)pid, strerror(errno));
    }
    int status = 0;
    int reaped = 0;
    for (int attempt = 0; attempt < 100; attempt++) {
        pid_t result = waitpid(pid, &status, WNOHANG);
        if (result == pid) {
            reaped = 1;
            break;
        }
        if (result < 0 && errno != EINTR) {
            host_fail("waitpid editor pid %d: %s", (int)pid, strerror(errno));
        }
        usleep(20000);
    }
    if (!reaped) {
        if (kill(pid, SIGKILL) != 0 && errno != ESRCH) {
            host_fail("kill -9 editor pid %d: %s", (int)pid, strerror(errno));
        }
        while (waitpid(pid, &status, 0) < 0) {
            if (errno == EINTR) {
                continue;
            }
            host_fail("waitpid editor pid %d: %s", (int)pid, strerror(errno));
        }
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
                                   const origin_connection *connection)
{
    char line[4096];
    int offset = snprintf(
        line, sizeof(line),
        "{\"kind\":\"connection\",\"record\":\"%s\",\"role\":\"%s\","
        "\"startup_id\":\"%s\",\"fixture_only_startup\":%s,"
        "\"session_launch_id_claimed\":%s,\"getlaunch_required\":%s,"
        "\"pid\":%d,\"fd_count\":%d,\"fds\":[",
        kind, connection->role, connection->startup_id,
        connection->startup_is_fixture_only ? "true" : "false",
        connection->session_launch_id_claimed ? "true" : "false",
        connection->getlaunch_required ? "true" : "false", connection->pid,
        connection->fd_count);
    for (int index = 0; index < connection->fd_count && index < 8; index++) {
        offset += snprintf(line + offset, sizeof(line) - (size_t)offset,
                           "%s%d", index == 0 ? "" : ",", connection->fds[index]);
    }
    snprintf(line + offset, sizeof(line) - (size_t)offset,
             "],\"authenticated\":%s,\"instance_generation\":%llu,"
             "\"connection_ref\":%llu,\"ref_state_before_setup\":%d,"
             "\"ref_state_active\":%d,\"ref_state_after_close\":%d,"
             "\"window_xid\":%llu,\"window_generation\":%llu,"
             "\"surface_upsert_owner_ref\":%llu,\"surface_upsert_request_ref\":%llu,"
             "\"frame_owner_ref\":%llu,\"frame_request_ref\":%llu,"
             "\"frame_presented\":%s,\"frame_presented_after_input\":%s,"
             "\"frame_token\":%llu,\"frame_pixel_digest\":%llu,"
             "\"frame_width\":%u,\"frame_height\":%u,\"frame_format\":%u,"
             "\"frame_byte_len\":%llu,\"destroy_origin_present\":%s,"
             "\"destroy_owner_ref\":%llu,\"destroy_request_ref\":%llu,"
             "\"input_host_records\":%d,\"input_evdev_events\":%d,"
             "\"frame_output_authority_present\":%s,"
             "\"frame_output_id\":\"%s\",\"frame_output_generation\":%llu,"
             "\"frame_output_commit_sequence\":%llu,"
             "\"frame_output_flip_result\":%d,"
             "\"frame_output_vblank_sequence\":%llu,"
             "\"frame_output_monotonic_ns\":%llu,"
             "\"frame_output_token\":%llu,"
             "\"frame_output_pixel_digest\":%llu,"
             "\"frame_output_owner_ref\":%llu,"
             "\"frame_output_window_generation\":%llu,"
             "\"frame_output_instance_generation\":%llu,"
             "\"frame_output_object_id\":%llu,"
             "\"frame_output_object_generation\":%llu,"
             "\"frame_output_frame_sequence\":%llu,\"text\":\"%s\"}",
             connection->authenticated ? "true" : "false",
             (unsigned long long)connection->instance_generation,
             (unsigned long long)connection->connection_ref,
             connection->ref_state_before_setup, connection->ref_state_active,
             connection->ref_state_after_close,
             (unsigned long long)connection->window_xid,
             (unsigned long long)connection->window_generation,
             (unsigned long long)connection->surface_upsert_owner_ref,
             (unsigned long long)connection->surface_upsert_request_ref,
             (unsigned long long)connection->frame_owner_ref,
             (unsigned long long)connection->frame_request_ref,
             connection->frame_presented_ok ? "true" : "false",
             connection->frame_presented_after_input ? "true" : "false",
             (unsigned long long)connection->frame_token,
             (unsigned long long)connection->frame_pixel_digest,
             connection->frame_width, connection->frame_height,
             connection->frame_format, (unsigned long long)connection->frame_byte_len,
             connection->destroy_origin_present ? "true" : "false",
             (unsigned long long)connection->destroy_owner_ref,
             (unsigned long long)connection->destroy_request_ref,
             connection->input_host_records, connection->input_evdev_events,
             connection->frame_output_authority_present ? "true" : "false",
             connection->frame_output_id,
             (unsigned long long)connection->frame_output_generation,
             (unsigned long long)connection->frame_output_commit_sequence,
             connection->frame_output_flip_result,
             (unsigned long long)connection->frame_output_vblank_sequence,
             (unsigned long long)connection->frame_output_monotonic_ns,
             (unsigned long long)connection->frame_output_token,
             (unsigned long long)connection->frame_output_pixel_digest,
             (unsigned long long)connection->frame_output_owner_ref,
             (unsigned long long)connection->frame_output_window_generation,
             (unsigned long long)connection->frame_output_instance_generation,
             (unsigned long long)connection->frame_output_object_id,
             (unsigned long long)connection->frame_output_object_generation,
             (unsigned long long)connection->frame_output_frame_sequence,
             connection->text);
    host_emit(state, line);
}

static void snapshot_b(host_state *state, origin_evidence *evidence)
{
    (void)state;
    origin_connection *b = &evidence->app_b;
    evidence->app_b_window_xid_before = b->window_xid;
    evidence->app_b_window_generation_before = b->window_generation;
    evidence->app_b_ref_before = b->connection_ref;
    evidence->app_b_frame_owner_before = b->frame_owner_ref;
    snprintf(evidence->app_b_text_before, sizeof(evidence->app_b_text_before), "%s",
             b->text);
}

static void require_presented(host_state *state, origin_connection *connection,
                              const char *label)
{
    pump_ms(state, 1000);
    if (!connection->frame_origin_present || !connection->frame_presented_ok ||
        !connection->frame_presented_after_input) {
        host_fail("%s: no presented frame after input (origin=%d presented=%d "
                  "after_input=%d)",
                  label, connection->frame_origin_present,
                  connection->frame_presented_ok,
                  connection->frame_presented_after_input);
    }
}

static void wait_for_closed_ref(host_state *state, origin_connection *connection,
                                int timeout_ms)
{
    for (int elapsed = 0; elapsed < timeout_ms; elapsed += 100) {
        pump_ms(state, 100);
        int ref_state = query_ref_state(state->inst, connection);
        if (ref_state == (int)XSV_V2_STALE && connection->destroy_origin_present) {
            connection->ref_state_after_close = ref_state;
            return;
        }
    }
    host_fail("closed application ref did not become STALE with a destroy origin");
}

static void fill_connection_from_log(host_state *state, origin_connection *connection,
                                     pid_t pid, const char *title,
                                     const char *log_path)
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
    if (connection->window_xid_valid && connection->window_xid != log.xid) {
        host_fail("application %s xid 0x%llx differs from origin xid 0x%llx",
                  title, (unsigned long long)log.xid,
                  (unsigned long long)connection->window_xid);
    }
    connection->window_xid = log.xid;
    connection->window_xid_valid = log.xid != 0;
    connection->window_x = log.x;
    connection->window_y = log.y;
    connection->window_width = log.width;
    connection->window_height = log.height;
    origin_evidence_set_app_text(state->ev, connection, log.text);
    connection->key_events = log.key_events;
    connection->changed_events = log.changed_events;
    connection->text_match = 1;
}

static void record_connection_arrivals(host_state *state,
                                       origin_connection *connection, pid_t pid,
                                       const char *title, const char *log_path)
{
    editor_log log;
    parse_editor_log(log_path, pid, title, &log);
    for (int index = 0; index < log.arrival_count; index++) {
        if (state->ev->input_arrival_count >= ORIGIN_HOST_INPUT_RECORD_LIMIT) {
            host_fail("too many input arrival originals");
        }
        const editor_log_arrival *source = &log.arrivals[index];
        origin_input_arrival_record *arrival =
            &state->ev->input_arrivals[state->ev->input_arrival_count++];
        memset(arrival, 0, sizeof(*arrival));
        arrival->sequence = ++state->input_arrival_sequence;
        snprintf(arrival->role, sizeof(arrival->role), "%s", connection->role);
        arrival->pid = connection->pid;
        arrival->connection_ref = connection->connection_ref;
        arrival->pointer = source->pointer;
        arrival->motion = source->motion;
        arrival->press = source->press;
        arrival->button = source->button;
        arrival->keyval = source->keyval;
        arrival->root_x = source->root_x;
        arrival->root_y = source->root_y;
        snprintf(arrival->name, sizeof(arrival->name), "%s", source->name);
        char line[1024];
        snprintf(line, sizeof(line),
                 "{\"kind\":\"input_app_arrival\",\"sequence\":%llu,"
                 "\"role\":\"%s\",\"pid\":%d,\"connection_ref\":%llu,"
                 "\"pointer\":%s,\"motion\":%s,\"state\":\"%s\","
                 "\"button\":%u,\"keyval\":%u,\"root_x\":%d,\"root_y\":%d,"
                 "\"name\":\"%s\"}",
                 (unsigned long long)arrival->sequence, arrival->role,
                 arrival->pid, (unsigned long long)arrival->connection_ref,
                 arrival->pointer ? "true" : "false",
                 arrival->motion ? "true" : "false",
                 arrival->press ? "press" : "release", arrival->button,
                 arrival->keyval, arrival->root_x, arrival->root_y,
                 arrival->name);
        host_emit(state, line);
    }
}

static void emit_input_chains(host_state *state)
{
    origin_evidence *evidence = state->ev;
    for (int index = 0; index < evidence->input_submit_count; index++) {
        const origin_input_submit_record *submit = &evidence->input_submits[index];
        if (submit->kind == XSV_HOST_INPUT_KIND_GRANT_DEVICE ||
            submit->arrival_sequence == 0) {
            continue;
        }
        char line[1024];
        snprintf(line, sizeof(line),
                 "{\"kind\":\"input_chain\",\"submit_sequence\":%llu,"
                 "\"host_kind\":%u,\"device_id\":%u,"
                 "\"evdev_first\":%llu,\"evdev_last\":%llu,"
                 "\"target_role\":\"%s\",\"target_pid\":%d,"
                 "\"target_connection_ref\":%llu,\"arrival_sequence\":%llu,"
                 "\"provenance\":\"uinput\"}",
                 (unsigned long long)submit->sequence, submit->kind,
                 submit->device_id, (unsigned long long)submit->evdev_first,
                 (unsigned long long)submit->evdev_last, submit->target_role,
                 submit->target_pid,
                 (unsigned long long)submit->target_connection_ref,
                 (unsigned long long)submit->arrival_sequence);
        host_emit(state, line);
    }
}

static void run_fixture(host_state *state)
{
    origin_evidence *evidence = state->ev;
    origin_evidence_init(evidence);
    host_identity_collect(&evidence->identity);
    evidence->deployment_identity_present = 1;
    if (!evidence->identity.complete) {
        host_fail("deployment identity incomplete: %s", evidence->identity.error);
    }
    char identity_line[8192];
    host_identity_json(&evidence->identity, identity_line, sizeof(identity_line));
    host_emit(state, identity_line);

    if (mkdir(state->workdir, 0777) != 0 && errno != EEXIST) {
        host_fail("mkdir workdir %s: %s", state->workdir, strerror(errno));
    }
    snprintf(state->xauth_path, sizeof(state->xauth_path), "%s/xauth", state->workdir);
    fill_cookie(state->cookie, sizeof(state->cookie));
    cookie_fingerprint(state->cookie, sizeof(state->cookie), state->cookie_id,
                       sizeof(state->cookie_id));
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
             "\"authenticated\":true,\"setup_auth\":\"MIT-MAGIC-COOKIE-1\"}",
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
    evidence->enabled_profiles = ORIGIN_HOST_ENABLED_PROFILES;

    xsv_config_v2 config;
    memset(&config, 0, sizeof(config));
    config.size = sizeof(config);
    config.abi_version = 2;
    config.root_width = ORIGIN_HOST_ROOT_WIDTH;
    config.root_height = ORIGIN_HOST_ROOT_HEIGHT;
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
    config.cookie_len = ORIGIN_HOST_COOKIE_BYTES;
    config.cookie = state->cookie;
    config.enabled_profiles = ORIGIN_HOST_ENABLED_PROFILES;
    config.max_buffer_bytes = 16777216;
    xsv_status_v2 created = xsv_create_v2(&config, &state->inst);
    if (created != ORIGIN_V2_OK) {
        host_fail("xsv_create_v2 returned %d", (int)created);
    }

    char listener_error[512] = "";
    if (open_x11_listener(state, listener_error, sizeof(listener_error)) != 0) {
        host_fail("%s", listener_error);
    }
    setup_input_devices(state);
    setup_output_path(state);

    inject_event(state, XSV_INPUT_ACTIVATE, 100, 80, 0, 0);
    pump_ms(state, 200);
    grant_host_input_devices(state);

    /* Application A (fixture startup A1): first authenticated peer. */
    snprintf(evidence->app_a.role, sizeof(evidence->app_a.role), "app-A");
    snprintf(evidence->app_a.startup_id, sizeof(evidence->app_a.startup_id),
             "fixture-startup-A1");
    pid_t a_pid = 0;
    char a_log[512];
    spawn_editor(state, &evidence->app_a, "origin-A", "editor-a1.log", 40, 40,
                 &a_pid, a_log, sizeof(a_log));
    wait_for_app(state, &evidence->app_a, a_pid, "origin-A", a_log, 10000);
    pump_ms(state, 500);
    click_at(state, &evidence->app_a, 120, 100, 1);
    type_text(state, &evidence->app_a, ORIGIN_HOST_TEXT_A);
    pump_ms(state, 800);
    expect_text("application A", a_log, a_pid, "origin-A", ORIGIN_HOST_TEXT_A);
    require_presented(state, &evidence->app_a, "application A");

    /* Application B (fixture startup B1): second authenticated peer, same
     * instance and same original X11 entry. */
    snprintf(evidence->app_b.role, sizeof(evidence->app_b.role), "app-B");
    snprintf(evidence->app_b.startup_id, sizeof(evidence->app_b.startup_id),
             "fixture-startup-B1");
    pid_t b_pid = 0;
    char b_log[512];
    spawn_editor(state, &evidence->app_b, "origin-B", "editor-b1.log", 520, 40,
                 &b_pid, b_log, sizeof(b_log));
    wait_for_app(state, &evidence->app_b, b_pid, "origin-B", b_log, 10000);
    pump_ms(state, 500);
    click_at(state, &evidence->app_b, 600, 100, 1);
    type_text(state, &evidence->app_b, ORIGIN_HOST_TEXT_B);
    pump_ms(state, 800);
    expect_text("application B", b_log, b_pid, "origin-B", ORIGIN_HOST_TEXT_B);
    require_presented(state, &evidence->app_b, "application B");
    fill_connection_from_log(state, &evidence->app_a, a_pid, "origin-A", a_log);
    fill_connection_from_log(state, &evidence->app_b, b_pid, "origin-B", b_log);
    snapshot_b(state, evidence);

    /* Close A through its normal entry; B must remain active and attributed. */
    char display_before[32];
    char xauth_before[ORIGIN_HOST_PATH_BYTES * 2];
    snprintf(display_before, sizeof(display_before), "%s", state->display);
    snprintf(xauth_before, sizeof(xauth_before), "%s", state->xauth_path);
    close_child(state, a_pid);
    wait_for_closed_ref(state, &evidence->app_a, 3000);
    int b_state_after_close = query_ref_state(state->inst, &evidence->app_b);
    if (b_state_after_close != (int)ORIGIN_V2_OK) {
        host_fail("application B ref state %d after A closed, expected OK",
                  b_state_after_close);
    }

    /* Restart A through the same original entry with a new fixture startup. */
    snprintf(evidence->app_a_restart.role,
             sizeof(evidence->app_a_restart.role), "app-A-restart");
    snprintf(evidence->app_a_restart.startup_id,
             sizeof(evidence->app_a_restart.startup_id), "fixture-startup-A2");
    pid_t a2_pid = 0;
    char a2_log[512];
    spawn_editor(state, &evidence->app_a_restart, "origin-A-restart",
                 "editor-a2.log", 40, 420, &a2_pid, a2_log, sizeof(a2_log));
    wait_for_app(state, &evidence->app_a_restart, a2_pid, "origin-A-restart", a2_log,
                 10000);
    if (evidence->app_a_restart.connection_ref ==
        evidence->app_a.connection_ref) {
        host_fail("restarted application reused the old connection ref");
    }
    evidence->new_ref_differs_from_old = 1;
    int old_state_after_restart = query_ref_state(state->inst, &evidence->app_a);
    if (old_state_after_restart != (int)XSV_V2_STALE) {
        host_fail("old application ref state %d after restart, expected STALE",
                  old_state_after_restart);
    }
    evidence->old_ref_stale_after_restart = 1;
    pump_ms(state, 500);
    click_at(state, &evidence->app_a_restart, 120, 480, 1);
    type_text(state, &evidence->app_a_restart, ORIGIN_HOST_TEXT_RESTART);
    pump_ms(state, 800);
    expect_text("restarted application A", a2_log, a2_pid, "origin-A-restart",
                ORIGIN_HOST_TEXT_RESTART);
    require_presented(state, &evidence->app_a_restart, "restarted application A");
    if (evidence->app_a_restart.window_generation ==
        evidence->app_a.window_generation) {
        host_fail("restarted application reused the old window generation");
    }
    evidence->old_ref_rejected_for_new_window = 1;
    evidence->restart_same_entry =
        strcmp(display_before, state->display) == 0 &&
        strcmp(xauth_before, state->xauth_path) == 0;

    int b_state_after_restart = query_ref_state(state->inst, &evidence->app_b);
    if (b_state_after_restart != (int)ORIGIN_V2_OK) {
        host_fail("application B ref state %d after A restarted, expected OK",
                  b_state_after_restart);
    }
    evidence->app_b_attribution_unchanged =
        evidence->app_b.window_xid == evidence->app_b_window_xid_before &&
        evidence->app_b.window_generation ==
            evidence->app_b_window_generation_before &&
        evidence->app_b.connection_ref == evidence->app_b_ref_before &&
        evidence->app_b.frame_owner_ref == evidence->app_b_frame_owner_before &&
        strcmp(evidence->app_b.text, evidence->app_b_text_before) == 0;
    if (!evidence->app_b_attribution_unchanged) {
        host_fail("application B attribution changed after A restarted");
    }

    fill_connection_from_log(state, &evidence->app_a, a_pid, "origin-A", a_log);
    fill_connection_from_log(state, &evidence->app_b, b_pid, "origin-B", b_log);
    fill_connection_from_log(state, &evidence->app_a_restart, a2_pid,
                             "origin-A-restart", a2_log);
    record_connection_arrivals(state, &evidence->app_a, a_pid, "origin-A", a_log);
    record_connection_arrivals(state, &evidence->app_b, b_pid, "origin-B", b_log);
    record_connection_arrivals(state, &evidence->app_a_restart, a2_pid,
                               "origin-A-restart", a2_log);
    int unmatched_input = origin_evidence_correlate_input(evidence);
    if (unmatched_input != 0) {
        host_fail("input origin correlation left %d unmatched submissions",
                  unmatched_input);
    }
    emit_input_chains(state);
    if (evidence->app_a.pid == evidence->app_b.pid ||
        evidence->app_a.pid == evidence->app_a_restart.pid ||
        evidence->app_b.pid == evidence->app_a_restart.pid) {
        host_fail("application pid collision between A, B and restarted A");
    }
    if (evidence->app_a.connection_ref == evidence->app_b.connection_ref ||
        evidence->app_a.connection_ref == evidence->app_a_restart.connection_ref ||
        evidence->app_b.connection_ref == evidence->app_a_restart.connection_ref) {
        host_fail("application connection ref collision");
    }
    evidence->instance_present = 1;
    evidence->instance_generation = state->instance_generation;
    if (!origin_evidence_same_instance(evidence)) {
        host_fail("application connections are not on the single X instance");
    }

    close_child(state, b_pid);
    close_child(state, a2_pid);
    xsv_stop(state->inst);
    if (xsv_destroy(state->inst) != XSV_OK) {
        host_fail("xsv_destroy failed");
    }
    state->inst = NULL;
    /* The library owns the adopted stream fds; do not close them again. */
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
    emit_connection_record(state, "app_a", &evidence->app_a);
    emit_connection_record(state, "app_b", &evidence->app_b);
    emit_connection_record(state, "app_a_restart", &evidence->app_a_restart);
    snprintf(line, sizeof(line),
             "{\"kind\":\"restart\",\"same_entry\":%s,\"old_ref_stale\":%s,"
             "\"new_ref_differs_from_old\":%s,\"old_ref_rejected_for_new_window\":%s,"
             "\"old_ref\":%llu,\"new_ref\":%llu,"
             "\"old_window_generation\":%llu,\"new_window_generation\":%llu}",
             evidence->restart_same_entry ? "true" : "false",
             evidence->old_ref_stale_after_restart ? "true" : "false",
             evidence->new_ref_differs_from_old ? "true" : "false",
             evidence->old_ref_rejected_for_new_window ? "true" : "false",
             (unsigned long long)evidence->app_a.connection_ref,
             (unsigned long long)evidence->app_a_restart.connection_ref,
             (unsigned long long)evidence->app_a.window_generation,
             (unsigned long long)evidence->app_a_restart.window_generation);
    host_emit(state, line);
    snprintf(line, sizeof(line),
             "{\"kind\":\"application_operations\",\"records\":%d,"
             "\"wire_probe_only\":%s,\"synthetic_events\":%s,"
             "\"screenshot_only\":%s,\"display_only\":%s}",
             evidence->app_operation_records,
             evidence->wire_probe_only ? "true" : "false",
             evidence->synthetic_events ? "true" : "false",
             evidence->screenshot_only ? "true" : "false",
             evidence->display_only ? "true" : "false");
    host_emit(state, line);

    char evidence_json[65536];
    origin_evidence_json(evidence, evidence_json, sizeof(evidence_json));
    host_emit(state, evidence_json);

    int confirmed = origin_evidence_confirmed(evidence);
    snprintf(line, sizeof(line),
             "{\"kind\":\"summary\",\"complete\":%s,\"same_instance\":%s,"
             "\"origin_dequeue_records\":%d,\"app_operation_records\":%d,"
             "\"wire_probe_only\":%s}",
             confirmed ? "true" : "false",
             origin_evidence_same_instance(evidence) ? "true" : "false",
             evidence->origin_dequeue_records, evidence->app_operation_records,
             evidence->wire_probe_only ? "true" : "false");
    host_emit(state, line);
    if (!confirmed) {
        host_fail("evidence validator rejected the origin fixture run");
    }
}

int main(int argc, char **argv)
{
    const char *record_path = NULL;
    const char *workdir = "/tmp/origin-host-fixture";
    const char *display = ":77";
    const char *editor = NULL;
    const char *card = "/dev/dri/card0";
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
        } else if (strcmp(argv[index], "--card") == 0 && index + 1 < argc) {
            card = argv[++index];
        } else if (strcmp(argv[index], "--help") == 0) {
            printf("usage: %s [--workdir DIR] [--display :N] [--editor PATH] "
                   "[--record PATH] [--card PATH] [--self-test-negatives]\n",
                   argv[0]);
            return 0;
        } else {
            fprintf(stderr, "unknown argument: %s\n", argv[index]);
            return 2;
        }
    }
    if (self_test) {
        int failures = origin_evidence_self_test_negatives(stdout);
        failures += self_test_socket_endpoints(stdout);
        failures += origin_kms_self_test_out_fence(stdout);
        if (failures != 0) {
            fprintf(stderr, "FAIL: %d negative self-test failures\n", failures);
            return 1;
        }
        printf("PASS origin-host negatives\n");
        return 0;
    }

    signal(SIGPIPE, SIG_IGN);
    host_state state;
    memset(&state, 0, sizeof(state));
    cleanup_state = &state;
    atexit(release_owned_socket_at_exit);
    origin_evidence evidence;
    state.ev = &evidence;
    state.listen_fd = -1;
    state.input_keyboard_fd = -1;
    state.input_keyboard_event_fd = -1;
    state.input_pointer_fd = -1;
    state.input_pointer_event_fd = -1;
    snprintf(state.display, sizeof(state.display), "%s", display);
    parse_display(display, state.display_number, sizeof(state.display_number));
    snprintf(state.socket_path, sizeof(state.socket_path), "/tmp/.X11-unix/X%s",
             state.display_number);
    snprintf(state.workdir, sizeof(state.workdir), "%s", workdir);
    resolve_editor_path(editor, state.editor_path, sizeof(state.editor_path));
    snprintf(state.card_path, sizeof(state.card_path), "%s", card);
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
    printf("PASS origin-host\n");
    return 0;
}
