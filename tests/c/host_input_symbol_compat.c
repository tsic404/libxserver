/*
 * Host-side input symbol compatibility probe.
 *
 * The same source is built twice: with the 17d1c5f public header and its old
 * dynamic symbol names, and with the candidate header and current names.
 * Both binaries link the candidate library.  The old build must report
 * unsupported without publishing xi2_modern; the rebuilt host publishes it
 * only after create, keymap, seat activation, and slave grants all succeed.
 */
#define _GNU_SOURCE
#include "libxserver.h"

#include <dlfcn.h>
#include <errno.h>
#include <limits.h>
#include <stdbool.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef HOST_INPUT_SUBMIT_SYMBOL
#define HOST_INPUT_SUBMIT_SYMBOL "xsv_submit_host_input_v2"
#endif
#ifndef HOST_INPUT_KEYMAP_SYMBOL
#define HOST_INPUT_KEYMAP_SYMBOL "xsv_set_host_keymap_v2"
#endif

typedef xsv_status (*host_input_submit_fn)(
    xsv_instance *, const xsv_host_input_v2 *, uint64_t *);
typedef xsv_status (*host_input_set_keymap_fn)(
    xsv_instance *, const xsv_host_input_keymap_v2 *);

struct host_input_api {
    host_input_submit_fn submit;
    host_input_set_keymap_fn set_keymap;
    bool available;
};

static void fail_line(int line, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    fprintf(stderr, "FAIL host-input-symbol-compat:%d: ", line);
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

static void check_library_identity(const char *library_path)
{
    Dl_info info;
    CHECK(dladdr((void *)&xsv_abi_version_v2, &info) != 0 &&
              info.dli_fname != NULL,
          "candidate entry did not resolve to a shared object");
    char expected[PATH_MAX];
    char actual[PATH_MAX];
    CHECK(realpath(library_path, expected) != NULL, "realpath(%s): %d",
          library_path, errno);
    CHECK(realpath(info.dli_fname, actual) != NULL, "realpath(%s): %d",
          info.dli_fname, errno);
    CHECK(strcmp(expected, actual) == 0,
          "loaded library is %s instead of %s", actual, expected);
}

static bool resolve_host_input(struct host_input_api *api)
{
    memset(api, 0, sizeof(*api));
    dlerror();
    void *submit = dlsym(RTLD_DEFAULT, HOST_INPUT_SUBMIT_SYMBOL);
    const char *submit_error = dlerror();
    dlerror();
    void *set_keymap = dlsym(RTLD_DEFAULT, HOST_INPUT_KEYMAP_SYMBOL);
    const char *keymap_error = dlerror();
    printf("resolve=%s:%s,%s:%s\n",
           HOST_INPUT_SUBMIT_SYMBOL,
           submit != NULL && submit_error == NULL ? "present" : "missing",
           HOST_INPUT_KEYMAP_SYMBOL,
           set_keymap != NULL && keymap_error == NULL ? "present" : "missing");
    if (submit == NULL || submit_error != NULL ||
        set_keymap == NULL || keymap_error != NULL) {
        return false;
    }
    memcpy(&api->submit, &submit, sizeof(api->submit));
    memcpy(&api->set_keymap, &set_keymap, sizeof(api->set_keymap));
    api->available = true;
    return true;
}

static void fill_config(xsv_config_v2 *config)
{
    static const char cookie[] = "compat-cookie";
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
    config->enabled_profiles = 1u | 2u | (1u << 6);
    config->max_buffer_bytes = 1024 * 1024;
    config->cookie = (const uint8_t *)cookie;
    config->formats = NULL;
}

static void activate_seat(xsv_instance *instance)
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
    for (int i = 0; i < 8; i++) {
        CHECK(xsv_dispatch(instance, 4096) == XSV_OK, "dispatch failed");
    }
}

static void install_keymap(struct host_input_api *api, xsv_instance *instance)
{
    xsv_host_input_keymap_v2 keymap;
    memset(&keymap, 0, sizeof(keymap));
    keymap.size = sizeof(keymap);
    keymap.abi_version = 2;
    keymap.num_groups = 1;
    keymap.revision = 1;
    keymap.group_names[0][0] = 'A';
    xsv_status status = api->set_keymap(instance, &keymap);
    CHECK(status == XSV_OK, "host keymap failed: %d", (int)status);
}

static void grant_slaves(struct host_input_api *api, xsv_instance *instance)
{
    static const struct {
        uint32_t device;
        uint32_t detail;
    } grants[] = {
        {4, 1u | 8u | 16u},
        {5, 2u},
        {6, 4u},
    };
    for (size_t i = 0; i < sizeof(grants) / sizeof(grants[0]); i++) {
        xsv_host_input_v2 input;
        memset(&input, 0, sizeof(input));
        input.size = sizeof(input);
        input.abi_version = 2;
        input.kind = XSV_HOST_INPUT_KIND_GRANT_DEVICE;
        input.device_id = grants[i].device;
        input.time_ms = 10 + i;
        input.detail = grants[i].detail;
        xsv_status status = api->submit(instance, &input, NULL);
        CHECK(status == XSV_OK, "grant slave %u failed: %d",
              grants[i].device, (int)status);
    }
}

int main(int argc, char **argv)
{
    CHECK(argc == 2,
          "usage: host_input_symbol_compat <library-path>");
    check_library_identity(argv[1]);
    struct host_input_api api;
    if (!resolve_host_input(&api)) {
        printf("host_input_capability=UNSUPPORTED reason=symbol\n");
        printf("ready=none\n");
        printf("PASS host-input-symbol-compat unsupported\n");
        return 0;
    }
    printf("stage=resolved\n");

    xsv_config_v2 config;
    fill_config(&config);
    xsv_instance *instance = NULL;
    xsv_status_v2 status = xsv_create_input_pairing_v2(&config, &instance);
    if (status != XSV_V2_OK || instance == NULL) {
        printf("host_input_capability=UNSUPPORTED reason=admission status=%d\n",
               (int)status);
        printf("ready=none\n");
        printf("PASS host-input-symbol-compat unsupported\n");
        return 0;
    }
    printf("stage=admission\n");

    install_keymap(&api, instance);
    printf("stage=keymap\n");
    activate_seat(instance);
    printf("stage=seat\n");
    grant_slaves(&api, instance);
    printf("stage=slave-granted\n");
    printf("ready=xi2_modern\n");

    CHECK(xsv_stop(instance) == XSV_OK, "stop failed");
    CHECK(xsv_destroy(instance) == XSV_OK, "destroy failed");
    printf("PASS host-input-symbol-compat xi2_modern\n");
    return 0;
}
