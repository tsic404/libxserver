/*
 * Previous-version ABI v2 host.  Compiled against the fixed old v2 header and
 * linked directly to the old entry points; it never references the pairing or
 * X05 extensions.  Running it against the real old library and the candidate
 * library proves the old entry path still creates an instance and delivers
 * core wire events to an independent XCB client.
 */
#define _GNU_SOURCE
#include "libxserver.h"

#include <dlfcn.h>
#include <errno.h>
#include <limits.h>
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
    fprintf(stderr, "FAIL legacy-v2-host:%d: ", line);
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

static void pump_dispatch(xsv_instance *instance)
{
    for (int i = 0; i < 8; i++) {
        CHECK(xsv_dispatch(instance, 4096) == XSV_OK, "dispatch failed");
    }
}

static struct child spawn_child(const char *binary, const char *mode,
                                xsv_instance *instance)
{
    int pair[2];
    int ready_pipe[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0, "socketpair: %d",
          errno);
    CHECK(pipe(ready_pipe) == 0, "ready pipe: %d", errno);
    pid_t pid = fork();
    CHECK(pid >= 0, "fork: %d", errno);
    if (pid == 0) {
        close(pair[0]);
        close(ready_pipe[0]);
        CHECK(dup2(pair[1], 0) == 0, "dup2 stdin: %d", errno);
        CHECK(dup2(ready_pipe[1], 3) == 3, "dup2 ready: %d", errno);
        if (pair[1] > 3) {
            close(pair[1]);
        }
        if (ready_pipe[1] > 3) {
            close(ready_pipe[1]);
        }
        execl(binary, "xcb_pairing_client", mode, (char *)NULL);
        _exit(127);
    }
    close(pair[1]);
    close(ready_pipe[1]);
    xsv_status_v2 adopted =
        xsv_adopt_client_v2(instance, pair[0], XSV_CLIENT_APPLICATION);
    CHECK(adopted == XSV_V2_OK, "adopt returned %d", (int)adopted);
    struct child child = {.pid = pid, .ready = ready_pipe[0]};
    return child;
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
            CHECK(xsv_dispatch(instance, 4096) == XSV_OK, "dispatch failed");
        }
        if (fds[1].revents & (POLLIN | POLLHUP)) {
            char value = 0;
            ssize_t got = read(ready_fd, &value, 1);
            CHECK(got == 1, "ready pipe read %zd (errno %d)", got, errno);
            CHECK(value == expected, "unexpected child byte %c (wanted %c)",
                  value, expected);
            return;
        }
    }
}

static void reap_child(struct child *child)
{
    int status = 0;
    pid_t done = waitpid(child->pid, &status, 0);
    CHECK(done == child->pid, "waitpid: %d", errno);
    CHECK(WIFEXITED(status), "XCB child did not exit normally (status %d)",
          status);
    CHECK(WEXITSTATUS(status) == 0, "XCB child failed with %d",
          WEXITSTATUS(status));
    close(child->ready);
}

static void check_loaded_library(const char *library_path)
{
    Dl_info info;
    CHECK(dladdr((void *)&xsv_create_v2, &info) != 0 &&
              info.dli_fname != NULL,
          "old entry did not resolve to a shared object");
    char expected[PATH_MAX];
    char actual[PATH_MAX];
    CHECK(realpath(library_path, expected) != NULL, "realpath(%s): %d",
          library_path, errno);
    CHECK(realpath(info.dli_fname, actual) != NULL, "realpath(%s): %d",
          info.dli_fname, errno);
    CHECK(strcmp(expected, actual) == 0,
          "old entry resolved to %s instead of %s", actual, expected);
}

static void check_extensions(const char *library_path, int expect_present)
{
    void *handle = dlopen(library_path, RTLD_NOW | RTLD_LOCAL);
    CHECK(handle != NULL, "library did not load: %s", dlerror());
    const char *old_symbols[] = {
        "xsv_abi_version_v2",
        "xsv_create_v2",
        "xsv_adopt_client_v2",
        "xsv_inject_input",
        "xsv_poll_fd",
        "xsv_dispatch",
        "xsv_next_event_v2",
        "xsv_stop",
        "xsv_destroy",
    };
    for (size_t i = 0; i < sizeof(old_symbols) / sizeof(old_symbols[0]); i++) {
        CHECK(dlsym(handle, old_symbols[i]) != NULL,
              "library missing old entry %s", old_symbols[i]);
    }
    const char *new_symbols[] = {
        "xsv_create_input_pairing_v2",
        "xsv_submit_host_input_v2",
        "xsv_inject_tracked_press_v2",
        "xsv_finish_tracked_press_v2",
        "xsv_set_host_keymap_v2",
    };
    for (size_t i = 0; i < sizeof(new_symbols) / sizeof(new_symbols[0]); i++) {
        dlerror();
        void *symbol = dlsym(handle, new_symbols[i]);
        const char *error = dlerror();
        if (expect_present) {
            CHECK(symbol != NULL && error == NULL,
                  "library missing extension %s", new_symbols[i]);
        } else {
            CHECK(symbol == NULL && error != NULL,
                  "library unexpectedly exposes %s", new_symbols[i]);
        }
    }
    const char *retired_symbols[] = {
        "xsv_submit_x05_input_v2",
        "xsv_set_x05_keymap_v2",
    };
    for (size_t i = 0; i < sizeof(retired_symbols) / sizeof(retired_symbols[0]); i++) {
        dlerror();
        void *symbol = dlsym(handle, retired_symbols[i]);
        const char *error = dlerror();
        CHECK(symbol == NULL && error != NULL,
              "library still exposes retired symbol %s", retired_symbols[i]);
    }
    dlclose(handle);
}

int main(int argc, char **argv)
{
    CHECK(argc == 4,
          "usage: legacy_v2_host <xcb-client> <library-path> <absent|present>");
    signal(SIGPIPE, SIG_IGN);
    int expect_present = strcmp(argv[3], "present") == 0;
    CHECK(expect_present || strcmp(argv[3], "absent") == 0,
          "unknown extension expectation %s", argv[3]);
    check_loaded_library(argv[2]);
    check_extensions(argv[2], expect_present);

    CHECK(xsv_abi_version_v2() == 2u, "xsv_abi_version_v2 returned %u",
          xsv_abi_version_v2());
    CHECK(xsv_abi_version() == 1u, "xsv_abi_version returned %u",
          xsv_abi_version());
    xsv_config_v2 config;
    fill_config(&config, 1u | 2u);
    xsv_instance *instance = NULL;
    xsv_status_v2 created = xsv_create_v2(&config, &instance);
    CHECK(created == XSV_V2_OK, "xsv_create_v2 returned %d",
          (int)created);
    CHECK(instance != NULL, "create returned no instance");
    xsv_event_v2 event;
    memset(&event, 0, sizeof(event));
    event.size = sizeof(event);
    event.abi_version = XSV_ABI_VERSION_V2;
    CHECK(xsv_next_event_v2(instance, &event) == XSV_V2_AGAIN,
          "xsv_next_event_v2 did not report AGAIN on an empty queue");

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

    struct child a = spawn_child(argv[1], "key_paired", instance);
    wait_byte(instance, a.ready, 'R');
    xsv_input press;
    memset(&press, 0, sizeof(press));
    press.size = sizeof(press);
    press.abi_version = XSV_ABI_VERSION;
    press.kind = XSV_INPUT_KEY_PRESS;
    press.x = 10;
    press.y = 10;
    press.keycode = 38;
    press.time = 10;
    CHECK(xsv_inject_input(instance, &press) == XSV_OK, "key press failed");
    wait_byte(instance, a.ready, 'P');
    xsv_input release;
    memset(&release, 0, sizeof(release));
    release.size = sizeof(release);
    release.abi_version = XSV_ABI_VERSION;
    release.kind = XSV_INPUT_KEY_RELEASE;
    release.x = 10;
    release.y = 10;
    release.keycode = 38;
    release.time = 20;
    CHECK(xsv_inject_input(instance, &release) == XSV_OK, "key release failed");
    wait_byte(instance, a.ready, 'D');
    reap_child(&a);
    CHECK(xsv_stop(instance) == XSV_OK, "stop failed");
    CHECK(xsv_destroy(instance) == XSV_OK, "destroy failed");
    printf("PASS legacy-v2-host %s\n", argv[3]);
    return 0;
}
