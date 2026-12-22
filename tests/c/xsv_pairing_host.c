/*
 * Shared-library C host for input_pairing_v2 with independent XCB clients.
 *
 * The host links libxserver.so, creates ABI-v2 extension instances with the
 * new symbols and drives one or two separately spawned XCB connections over
 * adopted sockets.  Each scenario checks the ABI result and the wire state
 * observed by the clients.
 */
#define _DEFAULT_SOURCE
#include "libxserver.h"

#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

static void fail_line(int line, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL pairing-xcb:%d: ", line);
    vfprintf(stderr, format, args);
    fprintf(stderr, "\n");
    va_end(args);
    exit(1);
}

#define CHECK(condition, ...)                                                  \
    do {                                                                       \
        if (!(condition)) {                                                    \
            fail_line(__LINE__, __VA_ARGS__);                                  \
        }                                                                      \
    } while (0)

struct child {
    pid_t pid;
    int ready;
    int command;
};

static void fill_config(xsv_config_v2 *config, uint32_t profiles)
{
    static const char cookie[] = "pairing-cookie";
    memset(config, 0, sizeof(*config));
    config->size = sizeof(*config);
    config->abi_version = 2;
    config->root_width = 320;
    config->root_height = 240;
    config->max_clients = 8;
    config->max_windows = 64;
    config->max_pixmaps = 64;
    config->max_bytes = 16 * 1024 * 1024;
    config->max_pending_events = 64;
    config->max_fds = 64;
    config->max_xwm_resources = 64;
    config->max_request_units = 0;
    config->max_output_bytes = 0;
    config->max_queued_input = 0;
    config->cookie_len = (uint32_t)strlen(cookie);
    config->format_count = 0;
    config->enabled_profiles = profiles;
    config->max_buffer_bytes = 1024 * 1024;
    config->cookie = (const uint8_t *)cookie;
    config->formats = NULL;
}

static xsv_instance *create_pairing_instance(uint32_t profiles)
{
    xsv_config_v2 config;
    fill_config(&config, profiles);
    xsv_instance *instance = NULL;
    xsv_status_v2 status = xsv_create_input_pairing_v2(&config, &instance);
    CHECK(status == XSV_V2_OK, "xsv_create_input_pairing_v2 returned %d", (int)status);
    CHECK(instance != NULL, "create returned no instance");
    return instance;
}

static void pump_dispatch(xsv_instance *instance)
{
    for (int i = 0; i < 8; i++) {
        xsv_status status = xsv_dispatch(instance, 4096);
        CHECK(status == XSV_OK, "dispatch returned %d", (int)status);
    }
}

static void wait_byte(xsv_instance *instance, int ready_fd, char expected)
{
    for (;;) {
        struct pollfd fds[2];
        fds[0].fd = xsv_poll_fd(instance);
        fds[0].events = POLLIN;
        fds[0].revents = 0;
        fds[1].fd = ready_fd;
        fds[1].events = POLLIN;
        fds[1].revents = 0;
        int ready = poll(fds, 2, 5000);
        CHECK(ready > 0, "timed out waiting for child byte %c", expected);
        if (fds[0].revents & POLLIN) {
            xsv_status status = xsv_dispatch(instance, 4096);
            CHECK(status == XSV_OK, "dispatch returned %d", (int)status);
        }
        if (fds[1].revents & (POLLIN | POLLHUP)) {
            char value = 0;
            ssize_t got = read(ready_fd, &value, 1);
            CHECK(got == 1, "ready pipe read %zd (errno %d)", got, errno);
            CHECK(value == expected, "unexpected child byte %c (wanted %c)", value,
                  expected);
            return;
        }
    }
}

static void send_command(struct child *child, char command)
{
    CHECK(write(child->command, &command, 1) == 1,
          "command pipe write failed (errno %d)", errno);
}

static struct child spawn_child(const char *binary, const char *mode,
                                xsv_instance *instance)
{
    int pair[2];
    int ready_pipe[2];
    int command_pipe[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0, "socketpair: %d", errno);
    CHECK(pipe(ready_pipe) == 0, "ready pipe: %d", errno);
    CHECK(pipe(command_pipe) == 0, "command pipe: %d", errno);
    pid_t pid = fork();
    CHECK(pid >= 0, "fork: %d", errno);
    if (pid == 0) {
        close(pair[0]);
        close(ready_pipe[0]);
        close(command_pipe[1]);
        CHECK(dup2(pair[1], 0) == 0, "dup2 stdin: %d", errno);
        CHECK(dup2(ready_pipe[1], 3) == 3, "dup2 ready: %d", errno);
        CHECK(dup2(command_pipe[0], 4) == 4, "dup2 command: %d", errno);
        if (pair[1] > 4) {
            close(pair[1]);
        }
        if (ready_pipe[1] > 4) {
            close(ready_pipe[1]);
        }
        if (command_pipe[0] > 4) {
            close(command_pipe[0]);
        }
        execl(binary, "xcb_pairing_client", mode, (char *)NULL);
        _exit(127);
    }
    close(pair[1]);
    close(ready_pipe[1]);
    close(command_pipe[0]);
    xsv_status_v2 adopted = xsv_adopt_client_v2(instance, pair[0], XSV_CLIENT_APPLICATION);
    CHECK(adopted == XSV_V2_OK, "adopt returned %d", (int)adopted);
    struct child child = {.pid = pid, .ready = ready_pipe[0], .command = command_pipe[1]};
    return child;
}

static void reap_child(struct child *child)
{
    int status = 0;
    pid_t done = waitpid(child->pid, &status, 0);
    CHECK(done == child->pid, "waitpid: %d", errno);
    CHECK(WIFEXITED(status), "XCB child did not exit normally (status %d)", status);
    CHECK(WEXITSTATUS(status) == 0, "XCB child failed with %d", WEXITSTATUS(status));
    close(child->ready);
    close(child->command);
}

static void activate(xsv_instance *instance)
{
    xsv_input activate;
    memset(&activate, 0, sizeof(activate));
    activate.size = sizeof(activate);
    activate.abi_version = XSV_ABI_VERSION;
    activate.kind = XSV_INPUT_ACTIVATE;
    activate.x = 10;
    activate.y = 10;
    activate.time = 1;
    CHECK(xsv_inject_input(instance, &activate) == XSV_OK, "activate failed");
    pump_dispatch(instance);
}

static void activate_at(xsv_instance *instance, uint64_t time_ms)
{
    xsv_input input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = XSV_ABI_VERSION;
    input.kind = XSV_INPUT_ACTIVATE;
    input.x = 10;
    input.y = 10;
    input.time = time_ms;
    CHECK(xsv_inject_input(instance, &input) == XSV_OK, "activate_at failed");
    pump_dispatch(instance);
}

static void deactivate_at(xsv_instance *instance, uint64_t time_ms)
{
    xsv_input input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = XSV_ABI_VERSION;
    input.kind = XSV_INPUT_DEACTIVATE;
    input.time = time_ms;
    CHECK(xsv_inject_input(instance, &input) == XSV_OK, "deactivate_at failed");
    pump_dispatch(instance);
}

static uint64_t inject_press(xsv_instance *instance, uint32_t kind,
                             uint32_t keycode, uint32_t button, uint64_t time)
{
    xsv_input press;
    memset(&press, 0, sizeof(press));
    press.size = sizeof(press);
    press.abi_version = XSV_ABI_VERSION;
    press.kind = kind;
    press.x = 10;
    press.y = 10;
    press.keycode = keycode;
    press.button = button;
    press.time = time;
    uint64_t press_id = 0;
    xsv_status status = xsv_inject_tracked_press_v2(instance, &press, &press_id);
    CHECK(status == XSV_OK, "xsv_inject_tracked_press_v2 returned %d", (int)status);
    CHECK(press_id != 0, "tracked press returned zero credential");
    return press_id;
}

static void finish_press(xsv_instance *instance, uint64_t press_id, uint64_t time_ms,
                         uint32_t mode, uint32_t outcome, uint32_t reason,
                         uint32_t release_count)
{
    xsv_press_finish_v2 finish;
    memset(&finish, 0, sizeof(finish));
    finish.size = sizeof(finish);
    finish.abi_version = 2;
    finish.press_id = press_id;
    finish.time_ms = time_ms;
    finish.mode = mode;
    xsv_press_result_v2 result;
    memset(&result, 0, sizeof(result));
    result.size = sizeof(result);
    result.abi_version = 2;
    xsv_status status = xsv_finish_tracked_press_v2(instance, &finish, &result);
    CHECK(status == XSV_OK, "xsv_finish_tracked_press_v2 returned %d", (int)status);
    CHECK(result.outcome == outcome, "outcome %u != %u", result.outcome, outcome);
    CHECK(result.reason == reason, "reason %u != %u", result.reason, reason);
    CHECK(result.release_count == release_count, "release_count %u != %u",
          result.release_count, release_count);
    CHECK(result.reserved == 0, "reserved %u", result.reserved);
}

static void finish_press_expect_status(xsv_instance *instance, uint64_t press_id,
                                       uint64_t time_ms, uint32_t mode,
                                       xsv_status expected)
{
    xsv_press_finish_v2 finish;
    memset(&finish, 0, sizeof(finish));
    finish.size = sizeof(finish);
    finish.abi_version = 2;
    finish.press_id = press_id;
    finish.time_ms = time_ms;
    finish.mode = mode;
    xsv_press_result_v2 result;
    memset(&result, 0x5A, sizeof(result));
    result.size = sizeof(result);
    result.abi_version = 2;
    xsv_status status = xsv_finish_tracked_press_v2(instance, &finish, &result);
    CHECK(status == expected, "xsv_finish_tracked_press_v2 returned %d (wanted %d)",
          (int)status, (int)expected);
    CHECK(result.outcome == 0x5A5A5A5Au && result.reason == 0x5A5A5A5Au &&
              result.release_count == 0x5A5A5A5Au && result.reserved == 0x5A5A5A5Au,
          "rejected finish touched result fields");
}

static xsv_status submit_host_input_raw(xsv_instance *instance, uint32_t kind,
                                  uint32_t device, uint64_t time_ms,
                                  uint32_t detail, int32_t x, int32_t y,
                                  int64_t delta, uint64_t *press_id)
{
    xsv_host_input_v2 input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = 2;
    input.kind = kind;
    input.device_id = device;
    input.time_ms = time_ms;
    input.root_x = x;
    input.root_y = y;
    input.detail = detail;
    input.delta = delta;
    return xsv_submit_host_input_v2(instance, &input, press_id);
}

static void submit_host_input(xsv_instance *instance, uint32_t kind, uint32_t device,
                       uint64_t time_ms, uint32_t detail, int32_t x, int32_t y)
{
    CHECK(submit_host_input_raw(instance, kind, device, time_ms, detail, x, y, 0, NULL) == XSV_OK,
          "host input record kind %u failed", kind);
}

static uint64_t submit_tracked_host_input(xsv_instance *instance, uint32_t kind,
                                          uint32_t device, uint64_t time_ms,
                                          uint32_t detail, int32_t x, int32_t y)
{
    uint64_t press_id = 0;
    xsv_status status = submit_host_input_raw(instance, kind, device, time_ms, detail, x, y, 0,
                                       &press_id);
    CHECK(status == XSV_OK, "tracked host input kind %u failed: %d", kind, (int)status);
    CHECK(press_id != 0, "tracked host input kind %u returned zero credential", kind);
    return press_id;
}

static void install_two_group_keymap(xsv_instance *instance)
{
    static xsv_host_input_keymap_v2 keymap;
    memset(&keymap, 0, sizeof(keymap));
    keymap.size = sizeof(keymap);
    keymap.abi_version = 2;
    keymap.num_groups = 2;
    keymap.revision = 1;
    memcpy(keymap.group_names[0], "English (US)", 12);
    memcpy(keymap.group_names[1], "Second", 6);
    xsv_host_input_key_v2 *key = &keymap.keys[38 - 8];
    key->groups[0].type = 0;
    key->groups[0].symbols[0] = 'a';
    key->groups[1].type = 0;
    key->groups[1].symbols[0] = 'q';
    xsv_host_input_key_v2 *shift = &keymap.keys[50 - 8];
    shift->real_mods = 1;
    shift->groups[0].type = 0;
    shift->groups[0].symbols[0] = 0xFFE1;
    shift->groups[1].type = 0;
    shift->groups[1].symbols[0] = 0xFFE1;
    CHECK(xsv_set_host_keymap_v2(instance, &keymap) == XSV_OK,
          "two-group keymap was refused");
}

static xsv_instance *start_host_input_scenario(void)
{
    xsv_instance *instance = create_pairing_instance(1u | 2u | 0x40u);
    activate(instance);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_GRANT_DEVICE, 4, 5, 1u | 8u | 16u, 0, 0);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_GRANT_DEVICE, 5, 6, 2u, 0, 0);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_GRANT_DEVICE, 6, 7, 4u, 0, 0);
    return instance;
}

static xsv_instance *start_paired_host_scenario(void)
{
    xsv_instance *instance = create_pairing_instance(1u | 2u | 0x40u);
    install_two_group_keymap(instance);
    activate(instance);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_GRANT_DEVICE, 4, 5, 1u | 8u | 16u, 0, 0);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_GRANT_DEVICE, 5, 6, 2u, 0, 0);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_GRANT_DEVICE, 6, 7, 4u, 0, 0);
    return instance;
}

static xsv_instance *start_scenario(void)
{
    xsv_instance *instance = create_pairing_instance(1u | 2u);
    activate(instance);
    return instance;
}

static void stop_instance(xsv_instance *instance)
{
    CHECK(xsv_stop(instance) == XSV_OK, "stop failed");
    CHECK(xsv_destroy(instance) == XSV_OK, "destroy failed");
}

/* Same focus, paired key release with exact time and no duplicate event. */
static void scenario_key_paired(const char *binary)
{
    xsv_instance *instance = start_scenario();
    struct child a = spawn_child(binary, "key_paired", instance);
    wait_byte(instance, a.ready, 'R');
    uint64_t press_id = inject_press(instance, XSV_INPUT_KEY_PRESS, 38, 0, 10);
    wait_byte(instance, a.ready, 'P');
    finish_press(instance, press_id, 20, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 1);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    reap_child(&a);
    stop_instance(instance);
}

/* Tracked master shift: press/release encode pre-change state and notify. */
static void scenario_tracked_key_state(const char *binary)
{
    xsv_instance *instance = create_pairing_instance(1u | 2u | 0x40u);
    activate(instance);
    struct child a = spawn_child(binary, "tracked_key_state", instance);
    wait_byte(instance, a.ready, 'R');
    uint64_t press_id = inject_press(instance, XSV_INPUT_KEY_PRESS, 50, 0, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');
    finish_press(instance, press_id, 20, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 1);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    reap_child(&a);
    stop_instance(instance);
}

/* Old v1 entry and tracked button with host input enabled: events carry the state
 * before the commit and queries observe it after the commit. */
static void scenario_old_entry_button_state(const char *binary)
{
    xsv_instance *instance = create_pairing_instance(1u | 2u | 0x40u);
    activate(instance);
    struct child a = spawn_child(binary, "old_entry_button_state", instance);
    wait_byte(instance, a.ready, 'R');

    xsv_input press;
    memset(&press, 0, sizeof(press));
    press.size = sizeof(press);
    press.abi_version = XSV_ABI_VERSION;
    press.kind = XSV_INPUT_BUTTON_PRESS;
    press.x = 10;
    press.y = 10;
    press.button = 1;
    press.time = 10;
    CHECK(xsv_inject_input(instance, &press) == XSV_OK,
          "old-entry button press failed");
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');

    xsv_input release;
    memset(&release, 0, sizeof(release));
    release.size = sizeof(release);
    release.abi_version = XSV_ABI_VERSION;
    release.kind = XSV_INPUT_BUTTON_RELEASE;
    release.x = 10;
    release.y = 10;
    release.button = 1;
    release.time = 20;
    CHECK(xsv_inject_input(instance, &release) == XSV_OK,
          "old-entry button release failed");
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'R');

    uint64_t press_id = inject_press(instance, XSV_INPUT_BUTTON_PRESS, 0, 1, 30);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'T');
    finish_press(instance, press_id, 40, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 2);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    reap_child(&a);
    stop_instance(instance);
}

/* Pointer press on A; B covers the point; release still reaches only A. */
static void scenario_button_cover(const char *binary)
{
    xsv_instance *instance = start_scenario();
    struct child a = spawn_child(binary, "button_paired_a", instance);
    wait_byte(instance, a.ready, 'R');
    struct child b = spawn_child(binary, "button_cover_b", instance);
    wait_byte(instance, b.ready, 'R');
    uint64_t press_id = inject_press(instance, XSV_INPUT_BUTTON_PRESS, 0, 1, 10);
    wait_byte(instance, a.ready, 'P');
    send_command(&b, 'M');
    wait_byte(instance, b.ready, 'm');
    finish_press(instance, press_id, 20, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 1);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    send_command(&b, 'V');
    wait_byte(instance, b.ready, 'v');
    reap_child(&a);
    reap_child(&b);
    stop_instance(instance);
}

/* Key press on A; focus switches to B; release still pairs with A only. */
static void scenario_key_focus_switch(const char *binary)
{
    xsv_instance *instance = start_scenario();
    struct child a = spawn_child(binary, "key_paired", instance);
    wait_byte(instance, a.ready, 'R');
    struct child b = spawn_child(binary, "key_focus_b", instance);
    wait_byte(instance, b.ready, 'R');
    uint64_t press_id = inject_press(instance, XSV_INPUT_KEY_PRESS, 38, 0, 10);
    wait_byte(instance, a.ready, 'P');
    send_command(&b, 'F');
    wait_byte(instance, b.ready, 'f');
    finish_press(instance, press_id, 20, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 1);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    send_command(&b, 'V');
    wait_byte(instance, b.ready, 'v');
    reap_child(&a);
    reap_child(&b);
    stop_instance(instance);
}

/* Explicit cancellation emits no paired release. */
static void scenario_key_cancel(const char *binary)
{
    xsv_instance *instance = start_scenario();
    struct child a = spawn_child(binary, "key_cancel_a", instance);
    wait_byte(instance, a.ready, 'R');
    uint64_t press_id = inject_press(instance, XSV_INPUT_KEY_PRESS, 38, 0, 10);
    wait_byte(instance, a.ready, 'P');
    finish_press(instance, press_id, 20, XSV_PRESS_FINISH_CANCEL,
                 XSV_PRESS_OUTCOME_CANCELLED, XSV_PRESS_REASON_HOST_CANCEL, 0);
    pump_dispatch(instance);
    send_command(&a, 'V');
    wait_byte(instance, a.ready, 'v');
    reap_child(&a);
    stop_instance(instance);
}

/* Unmap and remap never revives a proven press receipt. */
static void scenario_key_unmap_remap(const char *binary)
{
    xsv_instance *instance = start_scenario();
    struct child a = spawn_child(binary, "key_unmap_remap_a", instance);
    wait_byte(instance, a.ready, 'R');
    uint64_t press_id = inject_press(instance, XSV_INPUT_KEY_PRESS, 38, 0, 10);
    wait_byte(instance, a.ready, 'P');
    send_command(&a, 'U');
    wait_byte(instance, a.ready, 'u');
    send_command(&a, 'M');
    wait_byte(instance, a.ready, 'm');
    finish_press(instance, press_id, 20, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_CANCELLED, XSV_PRESS_REASON_UNPROVEN, 0);
    pump_dispatch(instance);
    send_command(&a, 'V');
    wait_byte(instance, a.ready, 'v');
    reap_child(&a);
    stop_instance(instance);
}

/* Admission accepts coupling with xi2_modern, refuses missing dependencies,
 * and plain v2 rejects new calls. */
static void scenario_admission_and_plain(void)
{
    xsv_config_v2 config;
    fill_config(&config, 1u | 2u | 0x40u);
    xsv_instance *instance = NULL;
    CHECK(xsv_create_input_pairing_v2(&config, &instance) == XSV_V2_OK,
          "host input pairing selection was refused");
    CHECK(instance != NULL, "host input pairing create returned no instance");
    stop_instance(instance);

    fill_config(&config, 2u);
    instance = NULL;
    CHECK(xsv_create_input_pairing_v2(&config, &instance) == XSV_V2_INVALID,
          "incomplete xwm_icccm_ewmh selection was admitted");
    CHECK(instance == NULL, "rejected incomplete selection returned an instance");

    fill_config(&config, 0);
    instance = NULL;
    CHECK(xsv_create_v2(&config, &instance) == XSV_V2_OK,
          "plain v2 instance could not be created");
    CHECK(instance != NULL, "plain v2 create returned no instance");
    xsv_input press;
    memset(&press, 0, sizeof(press));
    press.size = sizeof(press);
    press.abi_version = XSV_ABI_VERSION;
    press.kind = XSV_INPUT_KEY_PRESS;
    press.x = 10;
    press.y = 10;
    press.keycode = 38;
    press.time = 1;
    uint64_t press_id = 77;
    CHECK(xsv_inject_tracked_press_v2(instance, &press, &press_id) == XSV_INVALID,
          "plain v2 accepted tracked press");
    CHECK(press_id == 77, "rejected plain press changed press_id");
    xsv_press_finish_v2 finish;
    memset(&finish, 0, sizeof(finish));
    finish.size = sizeof(finish);
    finish.abi_version = 2;
    finish.press_id = 1;
    finish.time_ms = 2;
    finish.mode = 1;
    xsv_press_result_v2 result;
    memset(&result, 0, sizeof(result));
    result.size = sizeof(result);
    result.abi_version = 2;
    result.outcome = 99;
    result.reason = 99;
    result.release_count = 99;
    result.reserved = 99;
    CHECK(xsv_finish_tracked_press_v2(instance, &finish, &result) == XSV_INVALID,
          "plain v2 accepted tracked finish");
    CHECK(result.outcome == 99 && result.reason == 99 && result.release_count == 99 &&
              result.reserved == 99,
          "rejected plain finish touched result");
    CHECK(xsv_stop(instance) == XSV_OK, "plain stop failed");
    CHECK(xsv_destroy(instance) == XSV_OK, "plain destroy failed");
}

/* Host input records and keymap through the shared library. */
static void scenario_host_input_abi_and_errors(void)
{
    xsv_config_v2 config;
    xsv_instance *instance = NULL;
    fill_config(&config, 1u | 2u | 0x40u);
    CHECK(xsv_create_input_pairing_v2(&config, &instance) == XSV_V2_OK,
          "host input pairing create failed");
    CHECK(instance != NULL, "host input pairing create returned no instance");

    xsv_host_input_keymap_v2 keymap;
    memset(&keymap, 0, sizeof(keymap));
    keymap.size = sizeof(keymap);
    keymap.abi_version = 2;
    keymap.num_groups = 1;
    keymap.revision = 1;
    keymap.group_names[0][0] = 'A';
    CHECK(xsv_set_host_keymap_v2(instance, &keymap) == XSV_OK,
          "valid host keymap was refused");
    CHECK(xsv_set_host_keymap_v2(instance, &keymap) == XSV_INVALID,
          "repeated host keymap revision was accepted");

    activate(instance);
    xsv_host_input_v2 input;
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = 2;
    input.kind = XSV_HOST_INPUT_KIND_GRANT_DEVICE;
    input.device_id = 4;
    input.time_ms = 10;
    input.detail = 2;
    CHECK(xsv_submit_host_input_v2(instance, &input, NULL) == XSV_OK,
          "host keyboard grant was refused");

    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = 2;
    input.kind = XSV_HOST_INPUT_KIND_KEY_PRESS;
    input.device_id = 4;
    input.time_ms = 20;
    input.detail = 50;
    uint64_t press_id = 0;
    CHECK(xsv_submit_host_input_v2(instance, &input, &press_id) == XSV_OK,
          "host tracked key press was refused");
    CHECK(press_id != 0, "host tracked key press returned no credential");
    pump_dispatch(instance);
    xsv_press_finish_v2 finish;
    memset(&finish, 0, sizeof(finish));
    finish.size = sizeof(finish);
    finish.abi_version = 2;
    finish.press_id = press_id;
    finish.time_ms = 30;
    finish.mode = 2;
    xsv_press_result_v2 result;
    memset(&result, 0, sizeof(result));
    result.size = sizeof(result);
    result.abi_version = 2;
    CHECK(xsv_finish_tracked_press_v2(instance, &finish, &result) == XSV_OK,
          "host tracked key finish failed");
    CHECK(result.outcome == XSV_PRESS_OUTCOME_CANCELLED && result.release_count == 0,
          "host tracked key cancel returned %u/%u", result.outcome,
          result.release_count);

    uint64_t output = 77;
    input.size = 47;
    CHECK(xsv_submit_host_input_v2(instance, &input, &output) == XSV_INVALID,
          "short host input record was accepted");
    CHECK(output == 77, "short host input record changed press_id");
    input.size = sizeof(input);
    input.reserved = 1;
    CHECK(xsv_submit_host_input_v2(instance, &input, NULL) == XSV_INVALID,
          "reserved host input field was accepted");
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = 2;
    input.kind = XSV_HOST_INPUT_KIND_REVOKE_DEVICE;
    input.device_id = 4;
    input.time_ms = 40;
    CHECK(xsv_submit_host_input_v2(instance, &input, NULL) == XSV_OK,
          "host keyboard revoke was refused");
    CHECK(xsv_submit_host_input_v2(instance, &input, NULL) == XSV_NOT_FOUND,
          "repeated host revoke was not NOT_FOUND");
    stop_instance(instance);

    xsv_config_v2 plain;
    fill_config(&plain, 0);
    instance = NULL;
    CHECK(xsv_create_v2(&plain, &instance) == XSV_V2_OK,
          "plain v2 create failed");
    CHECK(xsv_set_host_keymap_v2(instance, &keymap) == XSV_INVALID,
          "plain v2 accepted a host keymap");
    memset(&input, 0, sizeof(input));
    input.size = sizeof(input);
    input.abi_version = 2;
    input.kind = XSV_HOST_INPUT_KIND_MOTION;
    input.device_id = 2;
    input.time_ms = 1;
    CHECK(xsv_submit_host_input_v2(instance, &input, NULL) == XSV_INVALID,
          "plain v2 accepted a host input record");
    CHECK(xsv_stop(instance) == XSV_OK, "plain stop failed");
    CHECK(xsv_destroy(instance) == XSV_OK, "plain destroy failed");
}

static void scenario_host_input_cooked(const char *binary)
{
    xsv_instance *instance = start_host_input_scenario();
    struct child a = spawn_child(binary, "host_input_cooked", instance);
    wait_byte(instance, a.ready, 'R');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_BUTTON_PRESS, 4, 10, 1, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_BUTTON_RELEASE, 4, 20, 1, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    reap_child(&a);
    stop_instance(instance);
}

static void scenario_host_input_revoke(const char *binary)
{
    xsv_instance *instance = start_host_input_scenario();
    struct child a = spawn_child(binary, "host_input_revoke", instance);
    wait_byte(instance, a.ready, 'R');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_BUTTON_PRESS, 4, 10, 1, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_REVOKE_DEVICE, 4, 30, 0, 0, 0);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    reap_child(&a);
    stop_instance(instance);
}

static void scenario_host_input_key_state(const char *binary)
{
    xsv_instance *instance = start_host_input_scenario();
    struct child a = spawn_child(binary, "host_input_key_state", instance);
    wait_byte(instance, a.ready, 'R');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 30, 50, 0, 0);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_KEY_RELEASE, 5, 40, 50, 0, 0);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    reap_child(&a);
    stop_instance(instance);
}

static void scenario_host_input_grab_conflict(const char *binary)
{
    xsv_instance *instance = start_host_input_scenario();
    struct child a = spawn_child(binary, "host_input_grab_a", instance);
    wait_byte(instance, a.ready, 'A');
    struct child b = spawn_child(binary, "host_input_grab_b", instance);
    wait_byte(instance, b.ready, 'C');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_MOTION, 4, 50, 0, 30, 40);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');
    send_command(&b, 'N');
    wait_byte(instance, b.ready, 'N');
    send_command(&a, 'U');
    wait_byte(instance, a.ready, 'U');
    send_command(&b, 'G');
    wait_byte(instance, b.ready, 'G');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_MOTION, 4, 60, 0, 70, 80);
    pump_dispatch(instance);
    wait_byte(instance, b.ready, 'Q');
    send_command(&a, 'V');
    wait_byte(instance, a.ready, 'V');
    reap_child(&a);
    reap_child(&b);
    stop_instance(instance);
}

static void scenario_host_input_revoke_preserve(const char *binary)
{
    xsv_instance *instance = start_host_input_scenario();
    struct child a = spawn_child(binary, "host_input_revoke_preserve", instance);
    wait_byte(instance, a.ready, 'R');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 10, 50, 0, 0);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_BUTTON_PRESS, 4, 20, 1, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'Q');
    /* The revoke barrier runs before queued records, so the surviving
     * keyboard release is timestamped after it. */
    submit_host_input(instance, XSV_HOST_INPUT_KIND_KEY_RELEASE, 5, 35, 50, 0, 0);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_REVOKE_DEVICE, 4, 30, 0, 0, 0);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    /* A touch sequence on the same connection ends before its own hierarchy
     * removal, without touching the already-revoked pointer device. */
    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_BEGIN, 6, 40, 1, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'T');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_REVOKE_DEVICE, 6, 50, 0, 0, 0);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    reap_child(&a);
    stop_instance(instance);
}

static void scenario_host_input_paired_two_views(const char *binary)
{
    xsv_instance *instance = start_paired_host_scenario();
    struct child a = spawn_child(binary, "host_input_paired_a", instance);
    wait_byte(instance, a.ready, 'R');
    struct child b = spawn_child(binary, "host_input_paired_b", instance);
    wait_byte(instance, b.ready, 'R');

    uint64_t first = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 10, 38, 0, 0);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');
    wait_byte(instance, b.ready, 'P');

    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SET_GROUP, 3, 12, 1, 0, 0, 0, NULL) == XSV_OK,
          "set group before success failed");
    pump_dispatch(instance);
    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SCROLL, 4, 13, 2, 0, 0,
                         (int64_t)2 << 32, NULL) == XSV_OK,
          "scroll accumulation before success failed");
    pump_dispatch(instance);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_BEGIN, 6, 14, 1, 20, 20);
    pump_dispatch(instance);

    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SCROLL, 4, 15, 2, 0, 0,
                         (int64_t)1 << 32, NULL) == XSV_OK,
          "queued scroll before success failed");
    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_UPDATE, 6, 16, 1, 30, 30);
    finish_press(instance, first, 40, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 2);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    wait_byte(instance, b.ready, 'D');

    uint64_t second = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 50, 37, 0, 0);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');
    wait_byte(instance, b.ready, 'P');
    send_command(&b, 'Q');
    reap_child(&b);
    pump_dispatch(instance);
    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SCROLL, 4, 55, 2, 0, 0,
                         (int64_t)2 << 32, NULL) == XSV_OK,
          "queued scroll before cancel failed");
    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_UPDATE, 6, 56, 1, 40, 40);
    finish_press(instance, second, 60, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_CANCELLED, XSV_PRESS_REASON_UNPROVEN, 0);
    pump_dispatch(instance);
    send_command(&a, 'V');
    wait_byte(instance, a.ready, 'V');

    // Verification probes only: no new group, scroll value or touch sequence.
    submit_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 71, 40, 0, 0);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_KEY_RELEASE, 5, 72, 40, 0, 0);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_END, 6, 75, 1, 40, 40);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'N');
    reap_child(&a);
    stop_instance(instance);
}

static void scenario_host_input_scroll_touch(const char *binary)
{
    xsv_instance *instance = start_host_input_scenario();
    struct child a = spawn_child(binary, "host_input_scroll_touch", instance);
    wait_byte(instance, a.ready, 'R');
    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SCROLL, 4, 30, 2, 0, 0,
                         (int64_t)5 << 31, NULL) == XSV_OK,
          "first scroll failed");
    pump_dispatch(instance);
    wait_byte(instance, a.ready, '1');
    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SCROLL, 4, 31, 2, 0, 0,
                         (int64_t)1 << 31, NULL) == XSV_OK,
          "second scroll failed");
    pump_dispatch(instance);
    wait_byte(instance, a.ready, '2');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_BUTTON_PRESS, 4, 35, 5, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, '3');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_BUTTON_RELEASE, 4, 36, 5, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, '4');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_BEGIN, 6, 40, 1, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'T');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_END, 6, 41, 1, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'D');
    reap_child(&a);
    stop_instance(instance);
}

static void scenario_host_input_deactivate(const char *binary)
{
    xsv_instance *instance = start_host_input_scenario();
    struct child a = spawn_child(binary, "host_input_deactivate", instance);
    wait_byte(instance, a.ready, 'R');
    submit_host_input(instance, XSV_HOST_INPUT_KIND_BUTTON_PRESS, 4, 10, 1, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'P');
    deactivate_at(instance, 20);
    wait_byte(instance, a.ready, 'D');
    activate_at(instance, 30);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_BUTTON_PRESS, 2, 40, 1, 10, 10);
    pump_dispatch(instance);
    wait_byte(instance, a.ready, 'N');
    reap_child(&a);
    stop_instance(instance);
}

/* Same connection/window arbitration: slave + master XI2 + core Shift,
 * grouped scroll/touch preservation, master removal and view invalidation. */
static void scenario_host_input_paired_select(const char *binary)
{
    xsv_instance *instance = start_paired_host_scenario();
    struct child a = spawn_child(binary, "host_input_paired_select", instance);
    wait_byte(instance, a.ready, 'R');
    struct child b = spawn_child(binary, "host_input_new_focus_b", instance);
    wait_byte(instance, b.ready, 'R');

    uint64_t first = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 10, 50, 0, 0);
    pump_dispatch(instance);
    send_command(&a, 'P');
    wait_byte(instance, a.ready, 'P');

    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SET_GROUP, 3, 12, 1, 0, 0, 0, NULL) == XSV_OK,
          "group switch before success failed");
    pump_dispatch(instance);
    send_command(&a, 'G');
    wait_byte(instance, a.ready, 'G');

    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SCROLL, 4, 13, 2, 0, 0,
                         -(1LL << 31), NULL) == XSV_OK,
          "negative scroll before success failed");
    pump_dispatch(instance);
    send_command(&a, 'S');
    wait_byte(instance, a.ready, 'S');

    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_BEGIN, 6, 14, 1, 20, 20);
    pump_dispatch(instance);
    send_command(&a, 'B');
    wait_byte(instance, a.ready, 'B');

    send_command(&b, 'F');
    wait_byte(instance, b.ready, 'f');

    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SCROLL, 4, 15, 2, 0, 0,
                         (int64_t)1 << 32, NULL) == XSV_OK,
          "queued scroll before success failed");
    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_UPDATE, 6, 16, 1, 30, 30);
    finish_press(instance, first, 40, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 2);
    pump_dispatch(instance);
    send_command(&a, 'D');
    wait_byte(instance, a.ready, 'D');
    send_command(&b, 'V');
    wait_byte(instance, b.ready, 'v');
    reap_child(&b);

    send_command(&a, 'F');
    wait_byte(instance, a.ready, 'f');
    uint64_t second = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 50, 50, 0, 0);
    pump_dispatch(instance);
    send_command(&a, 'P');
    wait_byte(instance, a.ready, 'P');

    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SCROLL, 4, 53, 3, 0, 0,
                         -(1LL << 31), NULL) == XSV_OK,
          "negative horizontal scroll before cancel failed");
    pump_dispatch(instance);
    send_command(&a, 'S');
    wait_byte(instance, a.ready, 'S');

    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_BEGIN, 6, 54, 2, 20, 20);
    pump_dispatch(instance);
    send_command(&a, 'B');
    wait_byte(instance, a.ready, 'B');

    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_SCROLL, 4, 55, 3, 0, 0,
                         (int64_t)1 << 32, NULL) == XSV_OK,
          "queued horizontal scroll before cancel failed");
    submit_host_input(instance, XSV_HOST_INPUT_KIND_TOUCH_UPDATE, 6, 56, 2, 30, 30);
    finish_press(instance, second, 60, XSV_PRESS_FINISH_CANCEL,
                 XSV_PRESS_OUTCOME_CANCELLED, XSV_PRESS_REASON_HOST_CANCEL, 0);
    pump_dispatch(instance);
    send_command(&a, 'D');
    wait_byte(instance, a.ready, 'D');

    send_command(&a, 'M');
    wait_byte(instance, a.ready, 'm');
    uint64_t third = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 70, 50, 0, 0);
    pump_dispatch(instance);
    send_command(&a, 'P');
    wait_byte(instance, a.ready, 'P');
    finish_press(instance, third, 80, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 2);
    pump_dispatch(instance);
    send_command(&a, 'D');
    wait_byte(instance, a.ready, 'D');

    send_command(&a, 'I');
    wait_byte(instance, a.ready, 'I');
    uint64_t fourth = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 90, 50, 0, 0);
    pump_dispatch(instance);
    send_command(&a, 'P');
    wait_byte(instance, a.ready, 'P');
    send_command(&a, 'U');
    wait_byte(instance, a.ready, 'u');
    pump_dispatch(instance);
    finish_press(instance, fourth, 100, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_CANCELLED, XSV_PRESS_REASON_UNPROVEN, 0);
    pump_dispatch(instance);
    send_command(&a, 'D');
    wait_byte(instance, a.ready, 'D');

    reap_child(&a);
    stop_instance(instance);
}

/* Cross-device synchronous freeze and replayed tracked press reasons. */
static void scenario_host_input_paired_freeze(const char *binary)
{
    xsv_instance *instance = start_paired_host_scenario();
    struct child a = spawn_child(binary, "host_input_paired_freeze", instance);
    wait_byte(instance, a.ready, 'R');

    send_command(&a, 'G');
    wait_byte(instance, a.ready, 'g');
    uint64_t frozen = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 10, 50, 0, 0);
    pump_dispatch(instance);
    send_command(&a, 'N');
    wait_byte(instance, a.ready, 'n');
    finish_press(instance, frozen, 20, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_CANCELLED, XSV_PRESS_REASON_GRAB_BLOCKED, 0);
    pump_dispatch(instance);
    send_command(&a, 'U');
    wait_byte(instance, a.ready, 'u');
    pump_dispatch(instance);
    send_command(&a, 'N');
    wait_byte(instance, a.ready, 'n');

    send_command(&a, 'G');
    wait_byte(instance, a.ready, 'g');
    uint64_t replayed = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 40, 50, 0, 0);
    pump_dispatch(instance);
    send_command(&a, 'N');
    wait_byte(instance, a.ready, 'n');
    send_command(&a, 'S');
    wait_byte(instance, a.ready, 's');
    pump_dispatch(instance);
    send_command(&a, 'P');
    wait_byte(instance, a.ready, 'p');
    send_command(&a, 'Y');
    wait_byte(instance, a.ready, 'y');
    finish_press(instance, replayed, 60, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_CANCELLED, XSV_PRESS_REASON_UNPROVEN, 0);
    pump_dispatch(instance);
    send_command(&a, 'D');
    wait_byte(instance, a.ready, 'd');

    reap_child(&a);
    stop_instance(instance);
}

/* Revoking the Shift source retires its credential while other sources work. */
static void scenario_host_input_paired_revoke(const char *binary)
{
    xsv_instance *instance = start_paired_host_scenario();
    submit_host_input(instance, XSV_HOST_INPUT_KIND_GRANT_DEVICE, 7, 8, 2, 0, 0);
    submit_host_input(instance, XSV_HOST_INPUT_KIND_GRANT_DEVICE, 8, 9, 2, 0, 0);
    pump_dispatch(instance);
    struct child a = spawn_child(binary, "host_input_paired_revoke", instance);
    wait_byte(instance, a.ready, 'R');

    uint64_t other = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 8, 20, 38, 0, 0);
    pump_dispatch(instance);
    send_command(&a, 'O');
    wait_byte(instance, a.ready, 'O');

    uint64_t shift = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 5, 30, 50, 0, 0);
    pump_dispatch(instance);
    send_command(&a, 'S');
    wait_byte(instance, a.ready, 'S');

    CHECK(submit_host_input_raw(instance, XSV_HOST_INPUT_KIND_REVOKE_DEVICE, 5, 40, 0, 0, 0, 0, NULL) == XSV_OK,
          "revoking Shift source failed");
    pump_dispatch(instance);
    send_command(&a, 'V');
    wait_byte(instance, a.ready, 'V');

    finish_press_expect_status(instance, shift, 45, XSV_PRESS_FINISH_PAIRED, XSV_NOT_FOUND);

    uint64_t fresh = submit_tracked_host_input(instance, XSV_HOST_INPUT_KIND_KEY_PRESS, 7, 50, 50, 0, 0);
    pump_dispatch(instance);
    send_command(&a, 'P');
    wait_byte(instance, a.ready, 'P');
    finish_press(instance, fresh, 60, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 2);
    pump_dispatch(instance);
    send_command(&a, 'D');
    wait_byte(instance, a.ready, 'D');

    finish_press(instance, other, 70, XSV_PRESS_FINISH_PAIRED,
                 XSV_PRESS_OUTCOME_RELEASED, 0, 2);
    pump_dispatch(instance);
    send_command(&a, 'O');
    wait_byte(instance, a.ready, 'O');

    reap_child(&a);
    stop_instance(instance);
}

int main(int argc, char **argv)
{
    CHECK(argc == 2, "usage: xsv_pairing_host <xcb-client>");
    signal(SIGPIPE, SIG_IGN);
    scenario_key_paired(argv[1]);
    scenario_tracked_key_state(argv[1]);
    scenario_old_entry_button_state(argv[1]);
    scenario_button_cover(argv[1]);
    scenario_key_focus_switch(argv[1]);
    scenario_key_cancel(argv[1]);
    scenario_key_unmap_remap(argv[1]);
    scenario_host_input_abi_and_errors();
    scenario_host_input_cooked(argv[1]);
    scenario_host_input_revoke(argv[1]);
    scenario_host_input_key_state(argv[1]);
    scenario_host_input_grab_conflict(argv[1]);
    scenario_admission_and_plain();
    scenario_host_input_revoke_preserve(argv[1]);
    scenario_host_input_scroll_touch(argv[1]);
    scenario_host_input_paired_two_views(argv[1]);
    scenario_host_input_deactivate(argv[1]);
    scenario_host_input_paired_select(argv[1]);
    scenario_host_input_paired_freeze(argv[1]);
    scenario_host_input_paired_revoke(argv[1]);
    printf("PASS pairing-xcb\n");
    return 0;
}
