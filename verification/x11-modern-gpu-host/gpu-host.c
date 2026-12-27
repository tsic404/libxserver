/*
 * Standalone GPU host fixture for X03 (C-X03-EVIDENCE).
 *
 * The fixture links the installed /usr/lib/libxserver.so, includes the
 * installed /usr/include/libxserver/ headers and uses libdrm for a bare
 * DRM/KMS output.  It opens the authorized render node itself, passes the
 * descriptor to xsv_create_gpu_v2, consumes BUFFER events from a poll/dispatch
 * loop, waits on the descriptor acquire sync_file, imports the complete
 * Surface snapshot through drmModeAddFB2 and atomic commit, and records the
 * physical page-flip/vblank output authority separately from logical
 * CompleteNotify.
 */
#include "gpu-host.h"
#include "kms.h"
#include "wire.h"

#include <drm_fourcc.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/random.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include <xf86drm.h>
#include <xf86drmMode.h>

#include <libxserver.h>

#define HOST_MAX_SURFACES 32
#define HOST_MAX_XID 0x100000u
#define HOST_MAX_DAMAGE 256u
#define HOST_MAX_PROBES 8
#define HOST_MAX_COMPLETIONS 256
#define HOST_MAX_DEVICES 16
#define HOST_MAX_DEFERRED 16
#define HOST_MAX_SETTLED 1024

#define PROFILE_CORE_MODERN 1ull
#define PROFILE_XWM 2ull
#define PROFILE_RENDER_ARGB 4ull
#define PROFILE_PRESENT_SOFTWARE 8ull
#define PROFILE_DRI3_DMABUF 16ull
#define PROFILE_PRESENT_TIMELINE 32ull
#define PROFILE_DEFAULT (PROFILE_CORE_MODERN | PROFILE_XWM | PROFILE_RENDER_ARGB | \
                         PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF)

#define HOST_EXTENSION_MASK_COMPLETE (1u << 1)
#define HOST_EXTENSION_MASK_IDLE (1u << 2)

typedef enum {
    SCENARIO_PASS = 0,
    SCENARIO_FAIL = 1,
    SCENARIO_MISSING = 2
} scenario_result;

typedef enum {
    PRESENT_NONE = 0,
    PRESENT_BUFFER = 1,
    PRESENT_FRAME = 2,
    PRESENT_FALLBACK = 3,
    PRESENT_COVERED = 4
} present_result;

typedef struct {
    int active;
    int announced;
    int mapped;
    uint64_t instance_generation;
    uint64_t object_id;
    uint64_t object_generation;
    uint32_t xid;
    int32_t x;
    int32_t y;
    uint32_t width;
    uint32_t height;
    uint32_t stacking;
} surface_record;

typedef struct {
    uint32_t pixel_x;
    uint32_t pixel_y;
    uint32_t rgb;
    char label[64];
} probe_point;

typedef struct {
    char card_path[256];
    char render_path[256];
    uint64_t card_rdev;
    uint64_t render_rdev;
    int has_card;
    int has_render;
    char label[GPU_HOST_OUTPUT_ID_BYTES];
} drm_device_info;

typedef struct {
    uint32_t width;
    uint32_t height;
    uint32_t fourcc;
    uint32_t damage_count;
    int full_damage;
    uint32_t serial;
    int is_buffer;
    uint64_t instance_generation;
    uint64_t object_id;
    uint64_t object_generation;
    uint64_t frame_sequence;
    int has_present_id;
    uint64_t present_id;
    uint64_t buffer_id;
    uint64_t buffer_generation;
    uint64_t token;
    uint64_t device_generation;
    uint64_t render_device_id;
    uint64_t output_generation;
    uint64_t commit_sequence;
    uint64_t vblank_sequence;
    uint64_t monotonic_time_ns;
    int confirmed;
} presented_info;

typedef struct host_state host_state;

typedef struct {
    kms_framebuffer frame;
    uint64_t token;
    int is_frame;
    uint32_t serial;
} deferred_present;

/* State held while an accepted atomic commit has no authoritative completion
 * yet.  The framebuffer, release fence and reader lease all stay live. */
typedef struct {
    int active;
    uint64_t commit_sequence;
    int release_fd;
    kms_framebuffer frame;
    int is_frame;
    uint64_t token;
    int scanout_verified;
    presentation_evidence authority;
    presented_info info;
    deferred_present deferred[HOST_MAX_DEFERRED];
    int deferred_count;
} uncertain_flip;

typedef struct {
    host_state *host;
    uint32_t completions[HOST_MAX_COMPLETIONS];
    int completion_count;
    uint64_t complete_total;
    uint64_t idle_total;
    uint32_t last_complete_serial;
} client_state;

struct host_state {
    xsv_instance *inst;
    int poll_fd;
    FILE *record;
    char record_path[256];
    host_identity identity;
    wire_client *client;
    wire_client *xwm_client;
    client_state *client_events;
    uint64_t instance_generation;
    int instance_generation_known;
    uint64_t device_generation;
    uint64_t render_device_id;
    uint64_t output_generation;
    int timeline;
    uint64_t profiles;
    char render_node_path[256];
    char card_path[256];
    kms_output kms;
    int output_open;
    int changed_crtc;
    uint8_t dri3_major;
    uint8_t present_major;
    uint8_t sync_major;
    uint32_t dri3_minor;
    uint32_t present_minor;
    uint32_t sync_minor;
    uint32_t present_capabilities;
    int dri3_open_rdev_match;
    int depth32_visual_present;
    uint64_t cookie_id;
    uint32_t next_xid;
    uint32_t next_present_serial;
    surface_record surfaces[HOST_MAX_SURFACES];
    wire_client client_storage;
    wire_client xwm_client_storage;
    client_state event_storage;
    xsv_window_request_v2 pending_requests[8];
    int pending_request_count;
    int have_current;
    int current_is_frame;
    uint64_t current_token;
    uint64_t current_object_id;
    uint64_t current_frame_sequence;
    uint64_t current_present_id;
    int current_has_present_id;
    uint64_t current_buffer_id;
    uint64_t current_buffer_generation;
    uint64_t current_render_device_id;
    uint64_t current_device_generation;
    uint32_t current_present_serial;
    uint64_t current_commit_sequence;
    int current_presented;
    int run_test_only;
    int test_only_checked;
    int test_only_rejected;
    int fallback_next_requested;
    int fallback_pending;
    uint64_t fallback_token;
    uint64_t fallback_surface;
    uint64_t fallback_expected_sequence;
    int fallback_awaiting_frame;
    uint64_t fallback_original_token;
    int fallback_frame_seen;
    uint64_t fallback_frame_sequence;
    uint64_t fallback_frame_commit_sequence;
    probe_point probes[HOST_MAX_PROBES];
    int probe_count;
    int last_probe_ok;
    presented_info last;
    int authority_count;
    int buffer_authority_count;
    int frame_authority_count;
    int presented_count;
    int covered_count;
    int upsert_count;
    int hide_count;
    int destroy_count;
    int window_request_count;
    uint32_t last_covered_serial;
    uint64_t last_covered_token;
    int uncertain_flip_count;
    uint32_t last_uncertain_serial;
    uint64_t last_uncertain_token;
    int blocked_submission_count;
    uint32_t last_blocked_serial;
    uint64_t last_blocked_token;
    flip_result last_authority_flip;
    uint64_t settled_tokens[HOST_MAX_SETTLED];
    int settled_token_count;
    uncertain_flip pending;
};

static host_state *g_active_host;

static uint64_t monotonic_ns(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) {
        return 0;
    }
    return (uint64_t)now.tv_sec * 1000000000ull + (uint64_t)now.tv_nsec;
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

void host_emit_evidence(FILE *record, const char *line)
{
    if (record != NULL) {
        fprintf(record, "%s\n", line);
        fflush(record);
    }
    printf("EVIDENCE %s\n", line);
    fflush(stdout);
}

static void host_emit(host_state *host, const char *format, ...)
{
    char line[4096];
    va_list args;
    va_start(args, format);
    vsnprintf(line, sizeof(line), format, args);
    va_end(args);
    host_emit_evidence(host->record, line);
}

static void host_pass(const char *format, ...)
{
    va_list args;
    va_start(args, format);
    printf("PASS ");
    vprintf(format, args);
    printf("\n");
    fflush(stdout);
    va_end(args);
}

static void host_observe(const char *format, ...)
{
    va_list args;
    va_start(args, format);
    printf("OBSERVED ");
    vprintf(format, args);
    printf("\n");
    fflush(stdout);
    va_end(args);
}

static void fresh_cookie(uint8_t cookie[32])
{
    size_t filled = 0;
    while (filled < 32) {
        ssize_t got = getrandom(cookie + filled, 32 - filled, 0);
        if (got < 0 && errno == EINTR) {
            continue;
        }
        if (got <= 0) {
            break;
        }
        filled += (size_t)got;
    }
    if (filled == 32) {
        return;
    }
    int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        host_fail("no OS random source for the cookie");
    }
    while (filled < 32) {
        ssize_t got = read(fd, cookie + filled, 32 - filled);
        if (got <= 0) {
            close(fd);
            host_fail("short read from /dev/urandom");
        }
        filled += (size_t)got;
    }
    close(fd);
}

static unsigned long long cookie_fingerprint(const uint8_t cookie[32])
{
    unsigned long long hash = 1469598103934665603ull;
    for (size_t index = 0; index < 32; index++) {
        hash ^= cookie[index];
        hash *= 1099511628211ull;
    }
    return hash;
}

static const char *path_basename(const char *path)
{
    const char *slash = strrchr(path, '/');
    return slash != NULL ? slash + 1 : path;
}

static int paths_match(const char *first, const char *second)
{
    return strcmp(first, second) == 0 ||
           strcmp(path_basename(first), path_basename(second)) == 0;
}

static int discover_drm_devices(drm_device_info *devices, int max_count)
{
    drmDevicePtr found[HOST_MAX_DEVICES];
    int count = drmGetDevices2(0, found, HOST_MAX_DEVICES);
    if (count < 0) {
        return 0;
    }
    int written = 0;
    for (int index = 0; index < count && written < max_count; index++) {
        drmDevicePtr device = found[index];
        if ((device->available_nodes & (1 << DRM_NODE_PRIMARY)) == 0 ||
            (device->available_nodes & (1 << DRM_NODE_RENDER)) == 0 ||
            device->nodes[DRM_NODE_PRIMARY] == NULL ||
            device->nodes[DRM_NODE_RENDER] == NULL) {
            continue;
        }
        drm_device_info *entry = &devices[written];
        memset(entry, 0, sizeof(*entry));
        snprintf(entry->card_path, sizeof(entry->card_path), "%s",
                 device->nodes[DRM_NODE_PRIMARY]);
        snprintf(entry->render_path, sizeof(entry->render_path), "%s",
                 device->nodes[DRM_NODE_RENDER]);
        struct stat card_stat;
        struct stat render_stat;
        if (stat(entry->card_path, &card_stat) == 0) {
            entry->card_rdev = card_stat.st_rdev;
            entry->has_card = 1;
        }
        if (stat(entry->render_path, &render_stat) == 0) {
            entry->render_rdev = render_stat.st_rdev;
            entry->has_render = 1;
        }
        if (device->bustype == DRM_BUS_PCI && device->deviceinfo.pci != NULL) {
            snprintf(entry->label, sizeof(entry->label), "pci:%04x:%04x",
                     device->deviceinfo.pci->vendor_id, device->deviceinfo.pci->device_id);
        } else {
            snprintf(entry->label, sizeof(entry->label), "drm:%.80s",
                     path_basename(entry->card_path));
        }
        written++;
    }
    drmFreeDevices(found, count);
    return written;
}

static uint32_t alloc_xid(host_state *host)
{
    if (host->next_xid >= HOST_MAX_XID) {
        host_fail("client XID space exhausted");
    }
    uint32_t xid = host->client->base | host->next_xid++;
    if (xid == 0) {
        host_fail("allocated zero XID");
    }
    return xid;
}

static surface_record *find_surface_by_object(host_state *host, uint64_t object_id)
{
    for (int index = 0; index < HOST_MAX_SURFACES; index++) {
        if (host->surfaces[index].active && host->surfaces[index].object_id == object_id) {
            return &host->surfaces[index];
        }
    }
    return NULL;
}

static surface_record *find_surface_by_xid(host_state *host, uint32_t xid)
{
    for (int index = 0; index < HOST_MAX_SURFACES; index++) {
        if (host->surfaces[index].active && host->surfaces[index].xid == xid) {
            return &host->surfaces[index];
        }
    }
    return NULL;
}

static surface_record *allocate_surface(host_state *host)
{
    for (int index = 0; index < HOST_MAX_SURFACES; index++) {
        if (!host->surfaces[index].active) {
            memset(&host->surfaces[index], 0, sizeof(host->surfaces[index]));
            host->surfaces[index].active = 1;
            return &host->surfaces[index];
        }
    }
    host_fail("surface table exhausted");
    return NULL;
}

static int rectangles_overlap(const surface_record *first, const surface_record *second)
{
    int64_t first_left = first->x;
    int64_t first_top = first->y;
    int64_t first_right = first_left + first->width;
    int64_t first_bottom = first_top + first->height;
    int64_t second_left = second->x;
    int64_t second_top = second->y;
    int64_t second_right = second_left + second->width;
    int64_t second_bottom = second_top + second->height;
    return first_left < second_right && second_left < first_right &&
           first_top < second_bottom && second_top < first_bottom;
}

static int surface_is_covered(host_state *host, const surface_record *target)
{
    for (int index = 0; index < HOST_MAX_SURFACES; index++) {
        const surface_record *other = &host->surfaces[index];
        if (!other->active || !other->mapped || other == target) {
            continue;
        }
        if (other->stacking > target->stacking && rectangles_overlap(other, target)) {
            return 1;
        }
    }
    return 0;
}

static void close_event_fds(const xsv_event_v2 *event)
{
    for (uint32_t index = 0; index < event->fd_count && index < 5; index++) {
        if (event->fds[index] >= 0) {
            close(event->fds[index]);
        }
    }
}

static int damage_rects_valid(const xsv_damage_rect_v2 *rects, uint32_t count,
                              uint32_t width, uint32_t height)
{
    for (uint32_t index = 0; index < count; index++) {
        if (rects[index].width == 0 || rects[index].height == 0 ||
            (uint64_t)rects[index].x + rects[index].width > width ||
            (uint64_t)rects[index].y + rects[index].height > height) {
            return 0;
        }
    }
    return 1;
}

static int damage_covers_full(const xsv_damage_rect_v2 *rects, uint32_t count,
                              uint32_t width, uint32_t height)
{
    if (count == 0) {
        return 0;
    }
    for (uint32_t row = 0; row < height; row++) {
        uint32_t covered_until = 0;
        for (;;) {
            uint32_t best = covered_until;
            for (uint32_t index = 0; index < count; index++) {
                if (row < rects[index].y || row >= rects[index].y + rects[index].height) {
                    continue;
                }
                if (rects[index].x <= covered_until &&
                    rects[index].x + rects[index].width > best) {
                    best = rects[index].x + rects[index].width;
                }
            }
            if (best == covered_until) {
                break;
            }
            covered_until = best;
            if (covered_until >= width) {
                break;
            }
        }
        if (covered_until < width) {
            return 0;
        }
    }
    return 1;
}

static void check_snapshot_probes(host_state *host, int plane_fd,
                                  const xsv_buffer_descriptor_v2 *descriptor)
{
    host->last_probe_ok = 1;
    if (host->probe_count == 0) {
        return;
    }
    size_t length = (size_t)descriptor->stride_bytes[0] * descriptor->height;
    void *mapped = mmap(NULL, length, PROT_READ, MAP_SHARED, plane_fd, 0);
    if (mapped == MAP_FAILED) {
        host_fail("mmap snapshot for probes: %s", strerror(errno));
    }
    for (int index = 0; index < host->probe_count; index++) {
        const probe_point *probe = &host->probes[index];
        if (probe->pixel_x >= descriptor->width || probe->pixel_y >= descriptor->height) {
            munmap(mapped, length);
            host_fail("probe %s lies outside %ux%u snapshot", probe->label,
                      descriptor->width, descriptor->height);
        }
        const uint8_t *pixel_address =
            (const uint8_t *)mapped + (size_t)probe->pixel_y * descriptor->stride_bytes[0] +
            (size_t)probe->pixel_x * 4;
        uint32_t pixel = *(const uint32_t *)pixel_address;
        uint32_t rgb = pixel & 0x00ffffffu;
        if (rgb != (probe->rgb & 0x00ffffffu)) {
            munmap(mapped, length);
            host->last_probe_ok = 0;
            host_fail("snapshot probe %s at %u,%u: got 0x%06x want 0x%06x",
                      probe->label, probe->pixel_x, probe->pixel_y, rgb,
                      probe->rgb & 0x00ffffffu);
        }
    }
    munmap(mapped, length);
    host_observe("snapshot-probes: count=%d ok=yes", host->probe_count);
}

static void remember_settled_token(host_state *host, uint64_t token)
{
    if (host->settled_token_count < HOST_MAX_SETTLED) {
        host->settled_tokens[host->settled_token_count++] = token;
    }
}

static int token_is_settled(const host_state *host, uint64_t token)
{
    for (int index = 0; index < host->settled_token_count; index++) {
        if (host->settled_tokens[index] == token) {
            return 1;
        }
    }
    return 0;
}

static int settle_lease(host_state *host, int is_frame, uint64_t token, uint32_t outcome,
                        int release_fd)
{
    xsv_status_v2 status =
        xsv_buffer_done_v2(host->inst, token, outcome, is_frame ? -1 : release_fd);
    if (status != XSV_V2_OK && status != XSV_V2_STALE) {
        if (release_fd >= 0) {
            close(release_fd);
        }
        host_fail("xsv_buffer_done_v2(token=%llu, outcome=%u) returned %d",
                  (unsigned long long)token, outcome, (int)status);
    }
    remember_settled_token(host, token);
    return (int)status;
}

static void emit_reader_end(host_state *host, int is_frame, uint64_t token,
                            const char *reason, uint64_t commit_sequence,
                            uint64_t time_ns, int settle_status)
{
    host_emit(host,
              "{\"kind\":\"reader_end\",\"token\":%llu,\"source_kind\":\"%s\","
              "\"reason\":\"%s\",\"after_commit_sequence\":%llu,"
              "\"monotonic_time_ns\":%llu,\"settle_status\":%d}",
              (unsigned long long)token, is_frame ? "frame" : "buffer", reason,
              (unsigned long long)commit_sequence, (unsigned long long)time_ns,
              settle_status);
}

static void copy_presented_info(host_state *host, const presented_info *info)
{
    host->last = *info;
}

static void run_test_only_check(host_state *host, const kms_framebuffer *frame,
                                const surface_record *surface, uint32_t width,
                                uint32_t height, uint64_t instance_generation,
                                uint64_t object_id, uint64_t object_generation,
                                uint64_t frame_sequence, uint64_t present_id,
                                uint64_t buffer_id, uint64_t buffer_generation,
                                uint64_t token, uint64_t render_device_id,
                                uint64_t device_generation)
{
    host->test_only_checked = 1;
    uint64_t before = host->kms.accepted_commit_sequence;
    kms_flip_outcome outcome;
    char error[256];
    int rc = kms_flip(&host->kms, frame, surface->x, surface->y, width, height, 1, &outcome,
                      error, sizeof(error));
    if (rc != 0 || outcome.result != FLIP_TEST_ONLY || outcome.has_vblank ||
        host->kms.accepted_commit_sequence != before) {
        host_fail("TEST_ONLY commit reported a flip or changed state: %s", error);
    }
    struct pollfd ready;
    ready.fd = host->kms.fd;
    ready.events = POLLIN;
    ready.revents = 0;
    if (poll(&ready, 1, 0) > 0 && (ready.revents & POLLIN) != 0) {
        host_fail("TEST_ONLY commit produced a page-flip event");
    }
    presentation_evidence record;
    evidence_init(&record);
    record.has_authority = 1;
    snprintf(record.output_id, sizeof(record.output_id), "%s", host->kms.output_id);
    record.output_generation = host->output_generation;
    record.accepted_commit_sequence = 0;
    record.flip = FLIP_TEST_ONLY;
    evidence_set_source(&record, instance_generation, object_id, object_generation,
                        frame_sequence, 1, present_id, 0);
    evidence_set_snapshot(&record, instance_generation, buffer_id, buffer_generation, token,
                          render_device_id, device_generation);
    evidence_set_mapping(&record, host->kms.output_id, host->output_generation, before + 1);
    if (evidence_presentation_confirmed(&record)) {
        host_fail("evidence validator accepted a TEST_ONLY commit");
    }
    char json[2048];
    evidence_json(&record, json, sizeof(json));
    host_emit(host, "%s", json);
    host->test_only_rejected = 1;
    host_observe("test-only-commit: accepted=yes flip_event=no presented=no");
}

static void remember_presented(host_state *host, const presented_info *info)
{
    copy_presented_info(host, info);
    host->authority_count++;
    if (info->is_buffer) {
        host->buffer_authority_count++;
    } else {
        host->frame_authority_count++;
    }
    if (info->confirmed) {
        host->presented_count++;
    }
}

static void emit_window_request(host_state *host, const xsv_window_request_v2 *request)
{
    host_emit(host,
              "{\"kind\":\"window_request\",\"request_kind\":%u,\"xid\":%u,"
              "\"window_generation\":%llu,\"request_id\":%llu,\"decision\":\"accept\","
              "\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u}",
              request->request_kind, request->xid,
              (unsigned long long)request->window_generation,
              (unsigned long long)request->request_id, request->x, request->y,
              request->width, request->height);
}

static void handle_window_request(host_state *host, const xsv_window_request_v2 *request)
{
    host->window_request_count++;
    xsv_window_result_v2 result;
    memset(&result, 0, sizeof(result));
    result.size = sizeof(result);
    result.abi_version = XSV_ABI_VERSION_V2;
    result.decision = XSV_DECISION_ACCEPT;
    result.instance_generation = request->instance_generation;
    result.request_id = request->request_id;
    result.window_generation = request->window_generation;
    result.xid = request->xid;
    result.x = request->x;
    result.y = request->y;
    result.width = request->width;
    result.height = request->height;
    xsv_status_v2 status = xsv_resolve_window_v2(host->inst, &result);
    if (status == XSV_V2_LIMIT) {
        if (host->pending_request_count < 8) {
            host->pending_requests[host->pending_request_count++] = *request;
        }
        return;
    }
    if (status != XSV_V2_OK) {
        host_fail("xsv_resolve_window_v2(kind=%u xid=0x%x) returned %d",
                  request->request_kind, request->xid, (int)status);
    }
    emit_window_request(host, request);
}

static void retry_pending_requests(host_state *host)
{
    int remaining = 0;
    for (int index = 0; index < host->pending_request_count; index++) {
        xsv_window_request_v2 request = host->pending_requests[index];
        xsv_window_result_v2 result;
        memset(&result, 0, sizeof(result));
        result.size = sizeof(result);
        result.abi_version = XSV_ABI_VERSION_V2;
        result.decision = XSV_DECISION_ACCEPT;
        result.instance_generation = request.instance_generation;
        result.request_id = request.request_id;
        result.window_generation = request.window_generation;
        result.xid = request.xid;
        result.x = request.x;
        result.y = request.y;
        result.width = request.width;
        result.height = request.height;
        xsv_status_v2 status = xsv_resolve_window_v2(host->inst, &result);
        if (status == XSV_V2_LIMIT) {
            host->pending_requests[remaining++] = request;
        } else if (status == XSV_V2_OK) {
            emit_window_request(host, &request);
        } else if (status != XSV_V2_OK) {
            host_fail("retry xsv_resolve_window_v2(xid=0x%x) returned %d", request.xid,
                      (int)status);
        }
    }
    host->pending_request_count = remaining;
}

static void handle_surface_upsert(host_state *host, const xsv_event_v2 *event)
{
    const xsv_surface_upsert_v2 *upsert = &event->payload.surface_upsert;
    surface_record *surface = find_surface_by_object(host, event->object_id);
    if (surface == NULL) {
        surface = allocate_surface(host);
    }
    int first_announce = !surface->announced;
    surface->announced = 1;
    surface->mapped = 1;
    surface->instance_generation = event->instance_generation;
    surface->object_id = event->object_id;
    surface->object_generation = event->object_generation;
    surface->xid = event->xid;
    surface->x = upsert->x;
    surface->y = upsert->y;
    surface->width = upsert->width;
    surface->height = upsert->height;
    surface->stacking = upsert->stacking;
    host->upsert_count++;
    host_emit(host,
              "{\"kind\":\"surface_upsert\",\"first\":%s,\"instance_generation\":%llu,"
              "\"object_id\":%llu,\"object_generation\":%llu,\"xid\":%u,"
              "\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u,\"stacking\":%u}",
              first_announce ? "true" : "false",
              (unsigned long long)event->instance_generation,
              (unsigned long long)event->object_id,
              (unsigned long long)event->object_generation, event->xid, upsert->x,
              upsert->y, upsert->width, upsert->height, upsert->stacking);
}

static void handle_surface_hide(host_state *host, const xsv_event_v2 *event)
{
    surface_record *surface = find_surface_by_object(host, event->object_id);
    if (surface == NULL) {
        surface = find_surface_by_xid(host, event->xid);
    }
    if (surface != NULL) {
        surface->mapped = 0;
    }
    host->hide_count++;
    host_emit(host,
              "{\"kind\":\"surface_hide\",\"instance_generation\":%llu,"
              "\"object_id\":%llu,\"xid\":%u}",
              (unsigned long long)event->instance_generation,
              (unsigned long long)event->object_id, event->xid);
}

static void handle_surface_destroy(host_state *host, const xsv_event_v2 *event)
{
    surface_record *surface = find_surface_by_object(host, event->object_id);
    if (surface == NULL) {
        surface = find_surface_by_xid(host, event->xid);
    }
    if (surface != NULL) {
        surface->active = 0;
        surface->announced = 0;
        surface->mapped = 0;
    }
    host->destroy_count++;
    host_emit(host,
              "{\"kind\":\"surface_destroy\",\"instance_generation\":%llu,"
              "\"object_id\":%llu,\"xid\":%u}",
              (unsigned long long)event->instance_generation,
              (unsigned long long)event->object_id, event->xid);
}

static void update_instance_generation(host_state *host, uint64_t generation)
{
    if (generation == 0) {
        return;
    }
    if (!host->instance_generation_known) {
        host->instance_generation = generation;
        host->instance_generation_known = 1;
    } else if (host->instance_generation != generation) {
        host_fail("event instance generation %llu does not match active %llu",
                  (unsigned long long)generation,
                  (unsigned long long)host->instance_generation);
    }
}

static void settle_replaced_current(host_state *host, int release_fd,
                                    uint64_t new_commit_sequence,
                                    uint64_t new_monotonic_time_ns)
{
    if (!host->have_current) {
        if (release_fd >= 0) {
            close(release_fd);
        }
        return;
    }
    int settle_status;
    if (host->current_is_frame) {
        settle_status =
            settle_lease(host, 1, host->current_token, XSV_BUFFER_PRESENTED, -1);
        if (release_fd >= 0) {
            close(release_fd);
        }
    } else {
        settle_status = settle_lease(host, 0, host->current_token,
                                     XSV_BUFFER_PRESENTED, release_fd);
    }
    emit_reader_end(host, host->current_is_frame, host->current_token, "scanout_replaced",
                    new_commit_sequence, new_monotonic_time_ns, settle_status);
    kms_framebuffer_release(&host->kms, &host->kms.current);
    host->have_current = 0;
}

static void emit_authority(host_state *host, const presentation_evidence *record)
{
    char json[2048];
    evidence_json(record, json, sizeof(json));
    host_emit(host, "%s", json);
    host->last_authority_flip = record->flip;
}

static void block_submission_while_frozen(host_state *host, kms_framebuffer *frame,
                                          uint64_t token, int is_frame, uint32_t serial,
                                          uint64_t frame_sequence)
{
    uncertain_flip *pending = &host->pending;
    if (pending->deferred_count >= HOST_MAX_DEFERRED) {
        host_fail("deferred present queue exhausted while output frozen");
    }
    deferred_present *entry = &pending->deferred[pending->deferred_count++];
    memset(entry, 0, sizeof(*entry));
    entry->frame = *frame;
    entry->token = token;
    entry->is_frame = is_frame;
    entry->serial = serial;
    memset(frame, 0, sizeof(*frame));
    host->blocked_submission_count++;
    host->last_blocked_serial = serial;
    host->last_blocked_token = token;
    host_emit(host,
              "{\"kind\":\"submission_blocked\",\"source_kind\":\"%s\","
              "\"present_serial\":%u,\"frame_sequence\":%llu,\"token\":%llu,"
              "\"output_id\":\"%s\",\"output_generation\":%llu,"
              "\"accepted_commit_sequence\":%llu,"
              "\"pending_commit_sequence\":%llu,\"output_frozen\":true,"
              "\"presented\":false}",
              is_frame ? "frame" : "buffer", serial,
              (unsigned long long)frame_sequence, (unsigned long long)token,
              host->kms.output_id, (unsigned long long)host->output_generation,
              (unsigned long long)host->kms.accepted_commit_sequence,
              (unsigned long long)host->kms.pending_commit_sequence);
    host_observe("submission-blocked: serial=%u token=%llu output frozen at commit %llu",
                 serial, (unsigned long long)token,
                 (unsigned long long)host->kms.pending_commit_sequence);
}

static void hold_uncertain_flip(host_state *host, kms_framebuffer *frame,
                                const kms_flip_outcome *outcome,
                                const presentation_evidence *record,
                                const presented_info *info, uint32_t present_serial,
                                char *error, size_t error_size)
{
    uncertain_flip *pending = &host->pending;
    if (pending->active) {
        host_fail("nested uncertain flip for commit %llu",
                  (unsigned long long)pending->commit_sequence);
    }
    memset(pending, 0, sizeof(*pending));
    pending->active = 1;
    pending->commit_sequence = outcome->commit_sequence;
    pending->release_fd = outcome->release_fd;
    pending->frame = *frame;
    memset(frame, 0, sizeof(*frame));
    pending->is_frame = info->is_buffer ? 0 : 1;
    pending->token = info->token;
    pending->authority = *record;
    pending->info = *info;
    int scanning = 0;
    if (kms_verify_pending_scanout(&host->kms, pending->frame.fb_id, &scanning, error,
                                   error_size) != 0) {
        host_fail("verify scanout for uncertain commit: %s", error);
    }
    pending->scanout_verified = scanning;
    host->uncertain_flip_count++;
    host->last_uncertain_serial = present_serial;
    host->last_uncertain_token = info->token;
    host_emit(host,
              "{\"kind\":\"flip_uncertain\",\"output_id\":\"%s\","
              "\"output_generation\":%llu,\"accepted_commit_sequence\":%llu,"
              "\"flip_result\":\"unknown\",\"presented\":false,"
              "\"token\":%llu,\"source_kind\":\"%s\","
              "\"scanout_verified\":%s,\"reader_retained\":true,"
              "\"framebuffer_retained\":true,\"release_fence_retained\":%s,"
              "\"output_frozen\":true}",
              host->kms.output_id, (unsigned long long)host->output_generation,
              (unsigned long long)pending->commit_sequence,
              (unsigned long long)pending->token,
              pending->is_frame ? "frame" : "buffer",
              scanning ? "true" : "false",
              pending->release_fd >= 0 ? "true" : "false");
    host_observe("flip-uncertain: commit=%llu scanout=%s token=%llu retained",
                 (unsigned long long)pending->commit_sequence,
                 scanning ? "yes" : "no", (unsigned long long)pending->token);
}

static void settle_deferred_presents(host_state *host, uint64_t commit_sequence,
                                     uint64_t time_ns)
{
    uncertain_flip *pending = &host->pending;
    for (int index = 0; index < pending->deferred_count; index++) {
        deferred_present *entry = &pending->deferred[index];
        int settle_status = settle_lease(host, entry->is_frame, entry->token,
                                         XSV_BUFFER_DROPPED, -1);
        emit_reader_end(host, entry->is_frame, entry->token,
                        "blocked_until_unknown_resolved", commit_sequence, time_ns,
                        settle_status);
        kms_framebuffer_release(&host->kms, &entry->frame);
    }
    pending->deferred_count = 0;
}

static void resolve_uncertain_flip(host_state *host, const char *trigger)
{
    uncertain_flip *pending = &host->pending;
    if (!pending->active) {
        return;
    }
    char error[256];
    kms_flip_outcome late;
    int late_rc = kms_poll_pending_flip(&host->kms, &late, error, sizeof(error));
    if (late_rc < 0) {
        host_fail("poll pending flip event: %s", error);
    }
    if (late_rc == 1) {
        pending->authority.flip = FLIP_SUCCESS;
        pending->authority.has_vblank = 1;
        pending->authority.vblank_sequence = late.vblank_sequence;
        pending->authority.has_time = 1;
        pending->authority.monotonic_time_ns = late.monotonic_time_ns;
        int confirmed = evidence_presentation_confirmed(&pending->authority);
        pending->info.vblank_sequence = late.vblank_sequence;
        pending->info.monotonic_time_ns = late.monotonic_time_ns;
        pending->info.confirmed = confirmed;
        emit_authority(host, &pending->authority);
        remember_presented(host, &pending->info);
        settle_replaced_current(host, pending->release_fd, pending->commit_sequence,
                                late.monotonic_time_ns);
        host->kms.current = pending->frame;
        host->have_current = 1;
        host->current_is_frame = pending->is_frame;
        host->current_token = pending->token;
        host->current_object_id = pending->info.object_id;
        host->current_frame_sequence = pending->info.frame_sequence;
        host->current_present_id = pending->info.present_id;
        host->current_has_present_id = pending->info.has_present_id;
        host->current_buffer_id = pending->info.buffer_id;
        host->current_buffer_generation = pending->info.buffer_generation;
        host->current_render_device_id = pending->info.render_device_id;
        host->current_device_generation = pending->info.device_generation;
        host->current_present_serial = pending->info.serial;
        host->current_commit_sequence = pending->commit_sequence;
        host->current_presented = 1;
        host_emit(host,
                  "{\"kind\":\"flip_resolved\",\"resolution\":\"late_flip_event\","
                  "\"trigger\":\"%s\",\"output_id\":\"%s\","
                  "\"output_generation\":%llu,\"accepted_commit_sequence\":%llu,"
                  "\"flip_result\":\"success\",\"presented\":%s,"
                  "\"vblank_sequence\":%llu,\"monotonic_time_ns\":%llu,"
                  "\"reader_settled\":true,\"output_frozen\":false}",
                  trigger, host->kms.output_id,
                  (unsigned long long)host->output_generation,
                  (unsigned long long)pending->commit_sequence,
                  confirmed ? "true" : "false",
                  (unsigned long long)late.vblank_sequence,
                  (unsigned long long)late.monotonic_time_ns);
        settle_deferred_presents(host, pending->commit_sequence, late.monotonic_time_ns);
        memset(pending, 0, sizeof(*pending));
        return;
    }

    int scanning = 0;
    if (kms_verify_pending_scanout(&host->kms, pending->frame.fb_id, &scanning, error,
                                   sizeof(error)) != 0) {
        host_fail("verify scanout before stop: %s", error);
    }
    uint64_t stop_time = monotonic_ns();
    int stop_fence = -1;
    if (kms_stop_scanout(&host->kms, 0, &stop_time, &stop_fence, error,
                         sizeof(error)) != 0) {
        host_fail("stop scanout for unknown flip: %s", error);
    }
    if (stop_fence >= 0) {
        int wait_fd = dup(stop_fence);
        if (wait_fd < 0) {
            host_fail("dup stop fence: %s", strerror(errno));
        }
        if (kms_wait_sync_file(wait_fd, 2000, error, sizeof(error)) != 0) {
            close(wait_fd);
            host_fail("wait stop fence: %s", error);
        }
        close(wait_fd);
    }
    int stopped_scanning = 0;
    if (kms_verify_pending_scanout(&host->kms, pending->frame.fb_id, &stopped_scanning,
                                   error, sizeof(error)) != 0) {
        host_fail("verify stopped scanout: %s", error);
    }
    if (stopped_scanning) {
        host_fail("pending framebuffer still scanning after stop fence");
    }
    kms_clear_pending(&host->kms);
    pending->authority.flip = FLIP_UNKNOWN;
    pending->authority.has_vblank = 0;
    pending->authority.has_time = 0;
    pending->info.confirmed = evidence_presentation_confirmed(&pending->authority);
    emit_authority(host, &pending->authority);
    remember_presented(host, &pending->info);
    if (host->have_current) {
        int settle_status;
        if (host->current_is_frame) {
            settle_status =
                settle_lease(host, 1, host->current_token, XSV_BUFFER_PRESENTED, -1);
            if (stop_fence >= 0) {
                close(stop_fence);
            }
        } else {
            settle_status = settle_lease(host, 0, host->current_token,
                                         XSV_BUFFER_PRESENTED, stop_fence);
        }
        emit_reader_end(host, host->current_is_frame, host->current_token,
                        "scanout_stopped_after_unknown_flip",
                        pending->commit_sequence, stop_time, settle_status);
        kms_framebuffer_release(&host->kms, &host->kms.current);
        host->have_current = 0;
    } else if (stop_fence >= 0) {
        close(stop_fence);
    }
    int pending_settle = settle_lease(host, pending->is_frame, pending->token,
                                      XSV_BUFFER_DROPPED, -1);
    emit_reader_end(host, pending->is_frame, pending->token,
                    "unknown_flip_scanout_stopped", pending->commit_sequence,
                    stop_time, pending_settle);
    if (pending->release_fd >= 0) {
        close(pending->release_fd);
        pending->release_fd = -1;
    }
    kms_framebuffer_release(&host->kms, &pending->frame);
    settle_deferred_presents(host, pending->commit_sequence, stop_time);
    host_emit(host,
              "{\"kind\":\"flip_resolved\",\"resolution\":\"verified_scanout_stop\","
              "\"trigger\":\"%s\",\"output_id\":\"%s\","
              "\"output_generation\":%llu,\"accepted_commit_sequence\":%llu,"
              "\"flip_result\":\"unknown\",\"presented\":false,"
              "\"scanout_was_scanning\":%s,\"scanout_stopped\":true,"
              "\"reader_settled\":true,\"output_frozen\":false}",
              trigger, host->kms.output_id,
              (unsigned long long)host->output_generation,
              (unsigned long long)pending->commit_sequence,
              scanning ? "true" : "false");
    memset(pending, 0, sizeof(*pending));
}

static void handle_buffer(host_state *host, const xsv_event_v2 *event)
{
    xsv_buffer_descriptor_v2 descriptor = event->payload.buffer;
    xsv_damage_rect_v2 damage[HOST_MAX_DAMAGE];
    uint32_t damage_count = descriptor.damage_count;
    if (damage_count > HOST_MAX_DAMAGE) {
        close_event_fds(event);
        host_fail("BUFFER damage_count %u exceeds fixture bound", damage_count);
    }
    if (damage_count > 0) {
        if (descriptor.damage == NULL) {
            close_event_fds(event);
            host_fail("BUFFER damage pointer is null with count %u", damage_count);
        }
        memcpy(damage, descriptor.damage, (size_t)damage_count * sizeof(damage[0]));
    }
    if (event->flags != 0 || event->request_id != 0 || event->status != XSV_V2_OK) {
        close_event_fds(event);
        host_fail("BUFFER header flags=%u request_id=%llu status=%u", event->flags,
                  (unsigned long long)event->request_id, event->status);
    }
    if (descriptor.size != sizeof(descriptor) || descriptor.abi_version != 2 ||
        descriptor.flags != 0 || descriptor.reserved2 != 0) {
        close_event_fds(event);
        host_fail("BUFFER descriptor size=%u abi=%u flags=%u reserved2=%u",
                  descriptor.size, descriptor.abi_version, descriptor.flags,
                  descriptor.reserved2);
    }
    size_t expected_payload =
        sizeof(descriptor) + (size_t)damage_count * sizeof(xsv_damage_rect_v2);
    if (event->payload_size != expected_payload) {
        close_event_fds(event);
        host_fail("BUFFER payload_size %u, want %zu", event->payload_size,
                  expected_payload);
    }
    if (descriptor.width == 0 || descriptor.height == 0 ||
        descriptor.fourcc == 0 || descriptor.plane_count != 1 ||
        descriptor.plane_fd_index[0] >= event->fd_count ||
        descriptor.stride_bytes[0] < descriptor.width * 4 ||
        descriptor.modifier != 0) {
        close_event_fds(event);
        host_fail("BUFFER layout unsupported: %ux%u fourcc=0x%x planes=%u "
                  "modifier=0x%llx stride=%u",
                  descriptor.width, descriptor.height, descriptor.fourcc,
                  descriptor.plane_count, (unsigned long long)descriptor.modifier,
                  descriptor.stride_bytes[0]);
    }
    if (!damage_rects_valid(damage, damage_count, descriptor.width, descriptor.height)) {
        close_event_fds(event);
        host_fail("BUFFER damage rectangles exceed %ux%u", descriptor.width,
                  descriptor.height);
    }
    if (descriptor.render_device_id != host->render_device_id ||
        descriptor.device_generation != host->device_generation) {
        close_event_fds(event);
        host_fail("BUFFER device identity %llu/%llu does not match authorized %llu/%llu",
                  (unsigned long long)descriptor.render_device_id,
                  (unsigned long long)descriptor.device_generation,
                  (unsigned long long)host->render_device_id,
                  (unsigned long long)host->device_generation);
    }
    update_instance_generation(host, event->instance_generation);
    surface_record *surface = find_surface_by_object(host, event->object_id);
    if (surface == NULL || !surface->announced) {
        close_event_fds(event);
        host_fail("BUFFER for surface %llu arrived before SURFACE_UPSERT",
                  (unsigned long long)event->object_id);
    }

    if (host->fallback_next_requested) {
        host->fallback_next_requested = 0;
        host->fallback_pending = 1;
        host->fallback_token = descriptor.token;
        host->fallback_surface = event->object_id;
        host_emit(host,
                  "{\"kind\":\"fallback_request\",\"instance_generation\":%llu,"
                  "\"object_id\":%llu,\"object_generation\":%llu,"
                  "\"frame_sequence\":%llu,\"present_id\":%llu,"
                  "\"buffer_id\":%llu,\"buffer_generation\":%llu,\"token\":%llu}",
                  (unsigned long long)event->instance_generation,
                  (unsigned long long)event->object_id,
                  (unsigned long long)event->object_generation,
                  (unsigned long long)event->frame_sequence,
                  (unsigned long long)descriptor.present_id,
                  (unsigned long long)descriptor.buffer_id,
                  (unsigned long long)descriptor.buffer_generation,
                  (unsigned long long)descriptor.token);
        close_event_fds(event);
        return;
    }

    if (surface_is_covered(host, surface)) {
        host->covered_count++;
        host->last_covered_serial = descriptor.present_serial;
        host->last_covered_token = descriptor.token;
        host_emit(host,
                  "{\"kind\":\"covered_update\",\"source_kind\":\"buffer\","
                  "\"presented\":false,\"instance_generation\":%llu,"
                  "\"object_id\":%llu,\"object_generation\":%llu,"
                  "\"frame_sequence\":%llu,\"present_id\":%llu,"
                  "\"present_serial\":%u,\"token\":%llu,"
                  "\"reason\":\"covered_by_higher_stacking_surface\"}",
                  (unsigned long long)event->instance_generation,
                  (unsigned long long)event->object_id,
                  (unsigned long long)event->object_generation,
                  (unsigned long long)event->frame_sequence,
                  (unsigned long long)descriptor.present_id, descriptor.present_serial,
                  (unsigned long long)descriptor.token);
        settle_lease(host, 0, descriptor.token, XSV_BUFFER_DROPPED, -1);
        close_event_fds(event);
        return;
    }

    int acquire_fd = -1;
    if (descriptor.sync_mode == 2) {
        if (descriptor.acquire_sync_fd_index >= event->fd_count) {
            close_event_fds(event);
            host_fail("BUFFER acquire sync index %u exceeds fd_count %u",
                      descriptor.acquire_sync_fd_index, event->fd_count);
        }
        acquire_fd = event->fds[descriptor.acquire_sync_fd_index];
        char error[256];
        if (kms_wait_sync_file(acquire_fd, 2000, error, sizeof(error)) != 0) {
            close_event_fds(event);
            host_fail("wait acquire sync_file: %s", error);
        }
        host_observe("acquire-sync: ready sync_fd_index=%u",
                     descriptor.acquire_sync_fd_index);
    } else if (descriptor.sync_mode != 1) {
        close_event_fds(event);
        host_fail("BUFFER sync_mode %u unsupported", descriptor.sync_mode);
    }
    int plane_fd = event->fds[descriptor.plane_fd_index[0]];
    check_snapshot_probes(host, plane_fd, &descriptor);
    kms_framebuffer frame;
    char error[256];
    if (kms_import_dmabuf(&host->kms, plane_fd, descriptor.width, descriptor.height,
                          descriptor.fourcc, descriptor.stride_bytes[0],
                          descriptor.offset_bytes[0], &frame, error, sizeof(error)) != 0) {
        close_event_fds(event);
        host_fail("import snapshot into KMS: %s", error);
    }
    close_event_fds(event);

    if (host->run_test_only && !host->test_only_checked) {
        run_test_only_check(host, &frame, surface, descriptor.width, descriptor.height,
                            event->instance_generation, event->object_id,
                            event->object_generation, event->frame_sequence,
                            descriptor.present_id, descriptor.buffer_id,
                            descriptor.buffer_generation, descriptor.token,
                            descriptor.render_device_id, descriptor.device_generation);
    }
    if (host->kms.commit_pending) {
        block_submission_while_frozen(host, &frame, descriptor.token, 0,
                                      descriptor.present_serial, event->frame_sequence);
        return;
    }

    kms_flip_outcome outcome;
    uint64_t mapped_sequence = host->kms.accepted_commit_sequence + 1;
    int rc = kms_flip(&host->kms, &frame, surface->x, surface->y, descriptor.width,
                      descriptor.height, 0, &outcome, error, sizeof(error));
    int accepted = (rc == 0 && outcome.accepted) ? 1 : 0;

    presentation_evidence record;
    evidence_init(&record);
    record.has_authority = 1;
    snprintf(record.output_id, sizeof(record.output_id), "%s", host->kms.output_id);
    record.output_generation = host->output_generation;
    record.accepted_commit_sequence = accepted ? outcome.commit_sequence : 0;
    record.flip = (rc == 0) ? outcome.result : FLIP_FAILED;
    record.has_vblank = outcome.has_vblank;
    record.vblank_sequence = outcome.vblank_sequence;
    record.has_time = outcome.has_time;
    record.monotonic_time_ns = outcome.monotonic_time_ns;
    evidence_set_source(&record, event->instance_generation, event->object_id,
                        event->object_generation, event->frame_sequence, 1,
                        descriptor.present_id, 0);
    evidence_set_snapshot(&record, event->instance_generation, descriptor.buffer_id,
                          descriptor.buffer_generation, descriptor.token,
                          descriptor.render_device_id, descriptor.device_generation);
    evidence_set_mapping(&record, host->kms.output_id, host->output_generation,
                         mapped_sequence);

    presented_info info;
    memset(&info, 0, sizeof(info));
    info.width = descriptor.width;
    info.height = descriptor.height;
    info.fourcc = descriptor.fourcc;
    info.damage_count = damage_count;
    info.full_damage = damage_covers_full(damage, damage_count, descriptor.width,
                                          descriptor.height);
    info.serial = descriptor.present_serial;
    info.is_buffer = 1;
    info.instance_generation = event->instance_generation;
    info.object_id = event->object_id;
    info.object_generation = event->object_generation;
    info.frame_sequence = event->frame_sequence;
    info.has_present_id = 1;
    info.present_id = descriptor.present_id;
    info.buffer_id = descriptor.buffer_id;
    info.buffer_generation = descriptor.buffer_generation;
    info.token = descriptor.token;
    info.device_generation = descriptor.device_generation;
    info.render_device_id = descriptor.render_device_id;
    info.output_generation = host->output_generation;
    info.commit_sequence = outcome.commit_sequence;
    info.vblank_sequence = outcome.vblank_sequence;
    info.monotonic_time_ns = outcome.monotonic_time_ns;
    if (rc == 0 && outcome.result == FLIP_UNKNOWN) {
        info.confirmed = 0;
        hold_uncertain_flip(host, &frame, &outcome, &record, &info,
                            descriptor.present_serial, error, sizeof(error));
        return;
    }
    int confirmed = evidence_presentation_confirmed(&record);
    info.confirmed = confirmed;
    emit_authority(host, &record);
    remember_presented(host, &info);

    if (!accepted || !confirmed) {
        if (accepted) {
            host_fail("accepted flip did not confirm physical presentation");
        }
        if (outcome.release_fd >= 0) {
            close(outcome.release_fd);
        }
        kms_framebuffer_release(&host->kms, &frame);
        settle_lease(host, 0, descriptor.token, XSV_BUFFER_DROPPED, -1);
        if (rc != 0) {
            host_observe("flip: failed %s", error);
        }
        return;
    }

    settle_replaced_current(host, outcome.release_fd, outcome.commit_sequence,
                            outcome.monotonic_time_ns);
    host->kms.current = frame;
    host->have_current = 1;
    host->current_is_frame = 0;
    host->current_token = descriptor.token;
    host->current_object_id = event->object_id;
    host->current_frame_sequence = event->frame_sequence;
    host->current_present_id = descriptor.present_id;
    host->current_has_present_id = 1;
    host->current_buffer_id = descriptor.buffer_id;
    host->current_buffer_generation = descriptor.buffer_generation;
    host->current_render_device_id = descriptor.render_device_id;
    host->current_device_generation = descriptor.device_generation;
    host->current_present_serial = descriptor.present_serial;
    host->current_commit_sequence = outcome.commit_sequence;
    host->current_presented = 1;
    host_pass("buffer-presented: serial=%u %ux%u fourcc=0x%x commit=%llu vblank=%llu "
              "time_ns=%llu damage=%u full=%s",
              descriptor.present_serial, descriptor.width, descriptor.height,
              descriptor.fourcc, (unsigned long long)outcome.commit_sequence,
              (unsigned long long)outcome.vblank_sequence,
              (unsigned long long)outcome.monotonic_time_ns, damage_count,
              info.full_damage ? "yes" : "no");
}

static void handle_frame(host_state *host, const xsv_event_v2 *event)
{
    xsv_frame_descriptor_v2 frame_info = event->payload.frame;
    xsv_damage_rect_v2 damage[HOST_MAX_DAMAGE];
    uint32_t damage_count = frame_info.damage_count;
    if (damage_count > HOST_MAX_DAMAGE) {
        host_fail("FRAME damage_count %u exceeds fixture bound", damage_count);
    }
    if (damage_count > 0) {
        if (frame_info.damage == NULL) {
            host_fail("FRAME damage pointer is null");
        }
        memcpy(damage, frame_info.damage, (size_t)damage_count * sizeof(damage[0]));
    }
    if (event->flags != 0 || event->request_id != 0 || event->status != XSV_V2_OK ||
        event->fd_count != 0) {
        host_fail("FRAME header flags=%u request_id=%llu status=%u fds=%u",
                  event->flags, (unsigned long long)event->request_id, event->status,
                  event->fd_count);
    }
    if (frame_info.size != sizeof(frame_info) || frame_info.abi_version != 2 ||
        frame_info.reserved != 0 || frame_info.pixels == NULL ||
        frame_info.width == 0 || frame_info.height == 0 ||
        frame_info.stride_bytes < frame_info.width * 4 ||
        frame_info.byte_len < (uint64_t)frame_info.stride_bytes * frame_info.height ||
        (frame_info.format != XSV_FORMAT_V2_BGRX8888 &&
         frame_info.format != XSV_FORMAT_V2_ARGB8888)) {
        host_fail("FRAME descriptor invalid: size=%u abi=%u fmt=%u %ux%u stride=%u len=%llu",
                  frame_info.size, frame_info.abi_version, frame_info.format,
                  frame_info.width, frame_info.height, frame_info.stride_bytes,
                  (unsigned long long)frame_info.byte_len);
    }
    if (!damage_rects_valid(damage, damage_count, frame_info.width, frame_info.height)) {
        host_fail("FRAME damage rectangles exceed %ux%u", frame_info.width,
                  frame_info.height);
    }
    update_instance_generation(host, event->instance_generation);
    surface_record *surface = find_surface_by_object(host, event->object_id);
    if (surface == NULL || !surface->announced) {
        host_fail("FRAME for surface %llu arrived before SURFACE_UPSERT",
                  (unsigned long long)event->object_id);
    }

    if (surface_is_covered(host, surface)) {
        host->covered_count++;
        host_emit(host,
                  "{\"kind\":\"covered_update\",\"source_kind\":\"frame\","
                  "\"presented\":false,\"instance_generation\":%llu,"
                  "\"object_id\":%llu,\"object_generation\":%llu,"
                  "\"frame_sequence\":%llu,\"token\":%llu,"
                  "\"reason\":\"covered_by_higher_stacking_surface\"}",
                  (unsigned long long)event->instance_generation,
                  (unsigned long long)event->object_id,
                  (unsigned long long)event->object_generation,
                  (unsigned long long)event->frame_sequence,
                  (unsigned long long)frame_info.token);
        settle_lease(host, 1, frame_info.token, XSV_BUFFER_DROPPED, -1);
        return;
    }

    uint32_t fourcc = frame_info.format == XSV_FORMAT_V2_ARGB8888
                          ? DRM_FORMAT_ARGB8888
                          : DRM_FORMAT_XRGB8888;
    kms_framebuffer frame;
    char error[256];
    if (kms_upload_frame(&host->kms, frame_info.pixels, frame_info.width,
                         frame_info.height, frame_info.stride_bytes, fourcc, &frame,
                         error, sizeof(error)) != 0) {
        host_fail("upload FRAME to KMS: %s", error);
    }
    if (host->kms.commit_pending) {
        block_submission_while_frozen(host, &frame, frame_info.token, 1, 0,
                                      event->frame_sequence);
        return;
    }

    kms_flip_outcome outcome;
    uint64_t mapped_sequence = host->kms.accepted_commit_sequence + 1;
    int rc = kms_flip(&host->kms, &frame, surface->x, surface->y, frame_info.width,
                      frame_info.height, 0, &outcome, error, sizeof(error));
    int accepted = (rc == 0 && outcome.accepted) ? 1 : 0;

    presentation_evidence record;
    evidence_init(&record);
    record.has_authority = 1;
    snprintf(record.output_id, sizeof(record.output_id), "%s", host->kms.output_id);
    record.output_generation = host->output_generation;
    record.accepted_commit_sequence = accepted ? outcome.commit_sequence : 0;
    record.flip = (rc == 0) ? outcome.result : FLIP_FAILED;
    record.has_vblank = outcome.has_vblank;
    record.vblank_sequence = outcome.vblank_sequence;
    record.has_time = outcome.has_time;
    record.monotonic_time_ns = outcome.monotonic_time_ns;
    evidence_set_source(&record, event->instance_generation, event->object_id,
                        event->object_generation, event->frame_sequence, 0, 0, 1);
    evidence_set_snapshot(&record, event->instance_generation, 0, 0, frame_info.token,
                          host->render_device_id, host->device_generation);
    evidence_set_mapping(&record, host->kms.output_id, host->output_generation,
                         mapped_sequence);

    presented_info info;
    memset(&info, 0, sizeof(info));
    info.width = frame_info.width;
    info.height = frame_info.height;
    info.fourcc = fourcc;
    info.damage_count = damage_count;
    info.full_damage = damage_covers_full(damage, damage_count, frame_info.width,
                                          frame_info.height);
    info.serial = 0;
    info.is_buffer = 0;
    info.instance_generation = event->instance_generation;
    info.object_id = event->object_id;
    info.object_generation = event->object_generation;
    info.frame_sequence = event->frame_sequence;
    info.has_present_id = 0;
    info.present_id = 0;
    info.buffer_id = 0;
    info.buffer_generation = 0;
    info.token = frame_info.token;
    info.device_generation = host->device_generation;
    info.render_device_id = host->render_device_id;
    info.output_generation = host->output_generation;
    info.commit_sequence = outcome.commit_sequence;
    info.vblank_sequence = outcome.vblank_sequence;
    info.monotonic_time_ns = outcome.monotonic_time_ns;
    if (rc == 0 && outcome.result == FLIP_UNKNOWN) {
        info.confirmed = 0;
        hold_uncertain_flip(host, &frame, &outcome, &record, &info, 0, error,
                            sizeof(error));
        return;
    }
    int confirmed = evidence_presentation_confirmed(&record);
    info.confirmed = confirmed;
    emit_authority(host, &record);
    remember_presented(host, &info);

    if (!accepted || !confirmed) {
        if (outcome.release_fd >= 0) {
            close(outcome.release_fd);
        }
        kms_framebuffer_release(&host->kms, &frame);
        settle_lease(host, 1, frame_info.token, XSV_BUFFER_DROPPED, -1);
        return;
    }

    settle_replaced_current(host, outcome.release_fd, outcome.commit_sequence,
                            outcome.monotonic_time_ns);
    host->kms.current = frame;
    host->have_current = 1;
    host->current_is_frame = 1;
    host->current_token = frame_info.token;
    host->current_object_id = event->object_id;
    host->current_frame_sequence = event->frame_sequence;
    host->current_present_id = 0;
    host->current_has_present_id = 0;
    host->current_buffer_id = 0;
    host->current_buffer_generation = 0;
    host->current_render_device_id = host->render_device_id;
    host->current_device_generation = host->device_generation;
    host->current_present_serial = 0;
    host->current_commit_sequence = outcome.commit_sequence;
    host->current_presented = 1;

    if (host->fallback_awaiting_frame &&
        event->frame_sequence == host->fallback_expected_sequence) {
        int settle_status = settle_lease(host, 0, host->fallback_original_token,
                                         XSV_BUFFER_DROPPED, -1);
        host_emit(host,
                  "{\"kind\":\"fallback_settled\",\"original_token\":%llu,"
                  "\"frame_sequence\":%llu,\"commit_sequence\":%llu,"
                  "\"settle_status\":%d,\"original_presented\":false}",
                  (unsigned long long)host->fallback_original_token,
                  (unsigned long long)event->frame_sequence,
                  (unsigned long long)outcome.commit_sequence, settle_status);
        host->fallback_awaiting_frame = 0;
        host->fallback_frame_seen = 1;
        host->fallback_frame_sequence = event->frame_sequence;
        host->fallback_frame_commit_sequence = outcome.commit_sequence;
    }
    host_pass("frame-presented: %ux%u fourcc=0x%x commit=%llu vblank=%llu time_ns=%llu",
              frame_info.width, frame_info.height, fourcc,
              (unsigned long long)outcome.commit_sequence,
              (unsigned long long)outcome.vblank_sequence,
              (unsigned long long)outcome.monotonic_time_ns);
}

static void drain_host_events(host_state *host)
{
    for (;;) {
        xsv_event_v2 event;
        memset(&event, 0, sizeof(event));
        event.size = sizeof(event);
        event.abi_version = XSV_ABI_VERSION_V2;
        xsv_status_v2 status = xsv_next_event_v2(host->inst, &event);
        if (status == XSV_V2_AGAIN) {
            return;
        }
        if (status != XSV_V2_OK) {
            host_fail("xsv_next_event_v2 returned %d", (int)status);
        }
        switch (event.tag) {
        case XSV_EVENT_V2_WINDOW_REQUEST:
            handle_window_request(host, &event.payload.window_request);
            break;
        case XSV_EVENT_V2_SURFACE_UPSERT:
            handle_surface_upsert(host, &event);
            break;
        case XSV_EVENT_V2_SURFACE_HIDE:
            handle_surface_hide(host, &event);
            break;
        case XSV_EVENT_V2_SURFACE_DESTROY:
            handle_surface_destroy(host, &event);
            break;
        case XSV_EVENT_V2_BUFFER:
            handle_buffer(host, &event);
            break;
        case XSV_EVENT_V2_FRAME:
            handle_frame(host, &event);
            break;
        default:
            break;
        }
    }
}

static void service_fallback(host_state *host)
{
    if (!host->fallback_pending) {
        return;
    }
    uint64_t sequence = 0;
    xsv_status_v2 status = xsv_buffer_fallback_v2(host->inst, host->fallback_token,
                                                  &sequence);
    if (status == XSV_V2_AGAIN) {
        return;
    }
    if (status != XSV_V2_OK) {
        host_fail("xsv_buffer_fallback_v2(token=%llu) returned %d",
                  (unsigned long long)host->fallback_token, (int)status);
    }
    host->fallback_pending = 0;
    host->fallback_awaiting_frame = 1;
    host->fallback_expected_sequence = sequence;
    host->fallback_original_token = host->fallback_token;
    host_emit(host,
              "{\"kind\":\"fallback_registered\",\"original_token\":%llu,"
              "\"expected_frame_sequence\":%llu}",
              (unsigned long long)host->fallback_original_token,
              (unsigned long long)sequence);
}

static void host_tick(host_state *host)
{
    if (host->inst == NULL) {
        return;
    }
    for (int round = 0; round < 8; round++) {
        if (xsv_dispatch(host->inst, 4096) != XSV_OK) {
            break;
        }
    }
    drain_host_events(host);
    service_fallback(host);
    if (host->pending_request_count > 0) {
        retry_pending_requests(host);
    }
    drain_host_events(host);
}

static void host_pump(void *user)
{
    host_state *host = user;
    if (host != NULL && host->inst != NULL) {
        host_tick(host);
    }
}

static void client_event_callback(void *user, const uint8_t *packet, size_t length)
{
    client_state *events = user;
    host_state *host = events->host;
    if (length < 32 || packet[0] != 35) {
        return;
    }
    uint16_t subtype = (uint16_t)(packet[8] | (packet[9] << 8));
    if (subtype == 1 && length >= 40) {
        uint8_t kind = packet[10];
        uint8_t mode = packet[11];
        uint32_t event_window = (uint32_t)(packet[12] | (packet[13] << 8) |
                                           (packet[14] << 16) | ((uint32_t)packet[15] << 24));
        uint32_t window = (uint32_t)(packet[16] | (packet[17] << 8) |
                                     (packet[18] << 16) | ((uint32_t)packet[19] << 24));
        uint32_t serial = (uint32_t)(packet[20] | (packet[21] << 8) |
                                     (packet[22] << 16) | ((uint32_t)packet[23] << 24));
        uint64_t ust = 0;
        uint64_t msc = 0;
        for (int index = 0; index < 8; index++) {
            ust |= (uint64_t)packet[24 + index] << (8 * index);
            msc |= (uint64_t)packet[32 + index] << (8 * index);
        }
        events->complete_total++;
        events->last_complete_serial = serial;
        if (events->completion_count < HOST_MAX_COMPLETIONS) {
            events->completions[events->completion_count++] = serial;
        } else {
            memmove(events->completions, events->completions + 1,
                    sizeof(events->completions[0]) * (HOST_MAX_COMPLETIONS - 1));
            events->completions[HOST_MAX_COMPLETIONS - 1] = serial;
        }
        host_emit(host,
                  "{\"kind\":\"logical_complete\",\"complete_kind\":%u,\"mode\":%u,"
                  "\"event_window\":%u,\"window\":%u,\"serial\":%u,"
                  "\"ust\":%llu,\"msc\":%llu,\"host_monotonic_ns\":%llu,"
                  "\"physical_presentation\":false}",
                  kind, mode, event_window, window, serial, (unsigned long long)ust,
                  (unsigned long long)msc, (unsigned long long)monotonic_ns());
    } else if (subtype == 2 && length >= 32) {
        uint32_t event_window = (uint32_t)(packet[12] | (packet[13] << 8) |
                                           (packet[14] << 16) | ((uint32_t)packet[15] << 24));
        uint32_t window = (uint32_t)(packet[16] | (packet[17] << 8) |
                                     (packet[18] << 16) | ((uint32_t)packet[19] << 24));
        uint32_t serial = (uint32_t)(packet[20] | (packet[21] << 8) |
                                     (packet[22] << 16) | ((uint32_t)packet[23] << 24));
        uint32_t pixmap = (uint32_t)(packet[24] | (packet[25] << 8) |
                                     (packet[26] << 16) | ((uint32_t)packet[27] << 24));
        uint32_t idle_fence = (uint32_t)(packet[28] | (packet[29] << 8) |
                                         (packet[30] << 16) | ((uint32_t)packet[31] << 24));
        events->idle_total++;
        host_emit(host,
                  "{\"kind\":\"logical_idle\",\"event_window\":%u,\"window\":%u,"
                  "\"serial\":%u,\"pixmap\":%u,\"idle_fence\":%u,"
                  "\"physical_presentation\":false}",
                  event_window, window, serial, pixmap, idle_fence);
    }
}

static int completion_seen(const client_state *events, uint32_t serial)
{
    for (int index = 0; index < events->completion_count; index++) {
        if (events->completions[index] == serial) {
            return 1;
        }
    }
    return 0;
}

static void client_drain_events(host_state *host)
{
    for (int round = 0; round < 16; round++) {
        if (!wire_consume_packet(host->client)) {
            break;
        }
        if (host->client->pending_error != 0) {
            break;
        }
    }
}

typedef int (*wait_predicate)(host_state *host, const void *context);

static int wait_for(host_state *host, wait_predicate predicate, const void *context,
                    int timeout_ms, const char *what)
{
    uint64_t deadline = monotonic_ns() + (uint64_t)timeout_ms * 1000000ull;
    for (;;) {
        host_tick(host);
        client_drain_events(host);
        if (predicate(host, context)) {
            return 1;
        }
        if (host->client->pending_error != 0) {
            return 0;
        }
        if (monotonic_ns() >= deadline) {
            host_fail("timed out waiting for %s", what);
        }
        usleep(1000);
    }
}

static int wait_for_completion(host_state *host, uint32_t serial, int timeout_ms)
{
    uint64_t deadline = monotonic_ns() + (uint64_t)timeout_ms * 1000000ull;
    for (;;) {
        host_tick(host);
        client_drain_events(host);
        if (completion_seen(host->client_events, serial)) {
            return 1;
        }
        if (monotonic_ns() >= deadline) {
            return 0;
        }
        usleep(1000);
    }
}

static int source_dmabuf_create(int card_fd, uint32_t width, uint32_t height,
                                uint32_t rgb, uint32_t alpha, int *out_fd,
                                uint32_t *out_pitch, char *error, size_t error_size)
{
    struct drm_mode_create_dumb dumb;
    memset(&dumb, 0, sizeof(dumb));
    dumb.width = width;
    dumb.height = height;
    dumb.bpp = 32;
    if (drmIoctl(card_fd, DRM_IOCTL_MODE_CREATE_DUMB, &dumb) != 0) {
        snprintf(error, error_size, "create source dumb buffer: %s", strerror(errno));
        return -1;
    }
    struct drm_mode_map_dumb map;
    memset(&map, 0, sizeof(map));
    map.handle = dumb.handle;
    if (drmIoctl(card_fd, DRM_IOCTL_MODE_MAP_DUMB, &map) != 0) {
        snprintf(error, error_size, "map source dumb buffer: %s", strerror(errno));
        drmModeDestroyDumbBuffer(card_fd, dumb.handle);
        return -1;
    }
    uint8_t *mapped = mmap(NULL, dumb.size, PROT_READ | PROT_WRITE, MAP_SHARED, card_fd,
                           (off_t)map.offset);
    if (mapped == MAP_FAILED) {
        snprintf(error, error_size, "mmap source dumb buffer: %s", strerror(errno));
        drmModeDestroyDumbBuffer(card_fd, dumb.handle);
        return -1;
    }
    uint32_t pixel = (alpha << 24) | (rgb & 0x00ffffffu);
    for (uint32_t row = 0; row < height; row++) {
        uint32_t *line = (uint32_t *)(mapped + (size_t)row * dumb.pitch);
        for (uint32_t column = 0; column < width; column++) {
            line[column] = pixel;
        }
    }
    munmap(mapped, dumb.size);
    int dmabuf_fd = -1;
    if (drmPrimeHandleToFD(card_fd, dumb.handle, DRM_CLOEXEC | DRM_RDWR, &dmabuf_fd) != 0) {
        snprintf(error, error_size, "export source dmabuf: %s", strerror(errno));
        drmModeDestroyDumbBuffer(card_fd, dumb.handle);
        return -1;
    }
    drmModeDestroyDumbBuffer(card_fd, dumb.handle);
    *out_fd = dmabuf_fd;
    *out_pitch = dumb.pitch;
    return 0;
}

static int wait_surface_announced(host_state *host, const void *context)
{
    const uint32_t *xid = context;
    surface_record *surface = find_surface_by_xid(host, *xid);
    return surface != NULL && surface->announced && surface->mapped;
}

static uint32_t client_create_top_level(host_state *host, int32_t x, int32_t y,
                                        uint32_t width, uint32_t height, int depth)
{
    wire_client *client = host->client;
    uint32_t window = alloc_xid(host);
    if (depth == 32) {
        if (!host->depth32_visual_present) {
            host_fail("depth-32 ARGB visual is absent");
        }
        uint32_t colormap = alloc_xid(host);
        wire_create_colormap(client, colormap, client->root,
                             client->depth32_visual.id);
        wire_create_window_with_colormap(client, window, client->root, 32, x, y, width,
                                         height, client->depth32_visual.id, colormap);
    } else {
        wire_create_window(client, window, client->root, depth, x, y, width, height, 0);
    }
    wire_map_window(client, window);
    int error = wire_roundtrip(client);
    if (error != 0) {
        host_fail("MapWindow 0x%x X error %d", window, error);
    }
    uint32_t eid = alloc_xid(host);
    wire_present_select_input(client, host->present_major, eid, window,
                              HOST_EXTENSION_MASK_COMPLETE | HOST_EXTENSION_MASK_IDLE);
    error = wire_roundtrip(client);
    if (error != 0) {
        host_fail("PresentSelectInput 0x%x X error %d", window, error);
    }
    wait_for(host, wait_surface_announced, &window, 4000, "SURFACE_UPSERT after map");
    return window;
}

static int wait_surface_destroyed(host_state *host, const void *context)
{
    const uint32_t *xid = context;
    surface_record *surface = find_surface_by_xid(host, *xid);
    return surface == NULL;
}

static void client_destroy_top_level(host_state *host, uint32_t window)
{
    wire_destroy_window(host->client, window);
    int error = wire_roundtrip(host->client);
    if (error != 0) {
        host_fail("DestroyWindow 0x%x X error %d", window, error);
    }
    wait_for(host, wait_surface_destroyed, &window, 4000, "SURFACE_DESTROY");
}

typedef struct {
    uint32_t serial;
    int before_buffer_count;
    int before_frame_count;
    int before_covered_count;
    int before_uncertain_count;
    int before_blocked_count;
    int before_fallback_seen;
    int fallback_requested;
} present_wait_context;

static int wait_present_outcome(host_state *host, const void *context)
{
    const present_wait_context *wait = context;
    if (host->client->pending_error != 0) {
        return 1;
    }
    if (host->buffer_authority_count > wait->before_buffer_count &&
        host->last.is_buffer && host->last.serial == wait->serial) {
        return 1;
    }
    if (host->covered_count > wait->before_covered_count &&
        host->last_covered_serial == wait->serial) {
        return 1;
    }
    if (host->uncertain_flip_count > wait->before_uncertain_count &&
        host->last_uncertain_serial == wait->serial) {
        return 1;
    }
    if (host->blocked_submission_count > wait->before_blocked_count &&
        host->last_blocked_serial == wait->serial) {
        return 1;
    }
    if (wait->fallback_requested) {
        if (host->fallback_frame_seen > wait->before_fallback_seen) {
            return 1;
        }
    } else if (host->frame_authority_count > wait->before_frame_count) {
        return 1;
    }
    return 0;
}

typedef struct {
    int is_buffer;
    int presented;
    int covered;
    int fallback;
    int uncertain;
    int blocked;
    int error;
    uint32_t serial;
    presented_info info;
} present_result_info;

static present_result_info client_present_dmabuf(host_state *host, uint32_t window,
                                                 int source_card_fd, uint32_t width,
                                                 uint32_t height, int depth,
                                                 uint32_t rgb, uint32_t alpha,
                                                 int request_fallback)
{
    present_result_info result;
    memset(&result, 0, sizeof(result));
    wire_client *client = host->client;
    char error[256];
    int dmabuf_fd = -1;
    uint32_t pitch = 0;
    if (source_dmabuf_create(source_card_fd, width, height, rgb, alpha, &dmabuf_fd,
                             &pitch, error, sizeof(error)) != 0) {
        host_fail("source dmabuf: %s", error);
    }
    uint32_t pixmap = alloc_xid(host);
    wire_dri3_pixmap_from_buffers(client, host->dri3_major, pixmap, window, width,
                                  height, (uint8_t)depth, 32, pitch, 0, 0, dmabuf_fd);
    close(dmabuf_fd);
    int error_code = wire_roundtrip(client);
    if (error_code != 0) {
        result.error = error_code;
        return result;
    }
    uint32_t serial = host->next_present_serial++;
    result.serial = serial;
    present_wait_context wait;
    memset(&wait, 0, sizeof(wait));
    wait.serial = serial;
    wait.before_buffer_count = host->buffer_authority_count;
    wait.before_frame_count = host->frame_authority_count;
    wait.before_covered_count = host->covered_count;
    wait.before_uncertain_count = host->uncertain_flip_count;
    wait.before_blocked_count = host->blocked_submission_count;
    wait.before_fallback_seen = host->fallback_frame_seen;
    wait.fallback_requested = request_fallback;
    if (request_fallback) {
        host->fallback_next_requested = 1;
    }
    wire_present_pixmap(client, host->present_major, window, pixmap, serial, 0, 0, 0, 0,
                        0, 0, 0, 0, 0, 0);
    error_code = wire_roundtrip(client);
    if (error_code != 0) {
        host->fallback_next_requested = 0;
        result.error = error_code;
        return result;
    }
    wait_for(host, wait_present_outcome, &wait, 5000, "Present outcome");
    if (host->client->pending_error != 0) {
        result.error = host->client->pending_error;
        host->client->pending_error = 0;
        return result;
    }
    if (host->covered_count > wait.before_covered_count &&
        host->last_covered_serial == serial) {
        result.covered = 1;
    }
    if (host->uncertain_flip_count > wait.before_uncertain_count &&
        host->last_uncertain_serial == serial) {
        result.uncertain = 1;
        result.is_buffer = host->pending.is_frame ? 0 : 1;
        result.presented = 0;
        result.info = host->pending.info;
    } else if (host->blocked_submission_count > wait.before_blocked_count &&
               host->last_blocked_serial == serial) {
        result.blocked = 1;
        result.is_buffer = 1;
        result.presented = 0;
        result.info.token = host->last_blocked_token;
    } else if (request_fallback && host->fallback_frame_seen > wait.before_fallback_seen) {
        result.fallback = 1;
        result.is_buffer = 0;
        result.presented = host->last.confirmed;
        result.info = host->last;
    } else if (host->buffer_authority_count > wait.before_buffer_count &&
               host->last.is_buffer && host->last.serial == serial) {
        result.is_buffer = 1;
        result.presented = host->last.confirmed;
        result.info = host->last;
    } else if (host->frame_authority_count > wait.before_frame_count) {
        result.is_buffer = 0;
        result.presented = host->last.confirmed;
        result.info = host->last;
    }
    if (!wait_for_completion(host, serial, 3000)) {
        host_fail("no logical CompleteNotify for present serial %u", serial);
    }
    return result;
}

/* ------------------------------------------------------------------ setup */

static void emit_runtime_identity(host_state *host, const char *render_node,
                                  const char *render_driver, const char *render_date,
                                  const char *render_desc)
{
    host_emit(host,
              "{\"kind\":\"identity\",\"fixture\":\"verification/x11-modern-gpu-host\","
              "\"library_abi_v1\":%u,\"library_abi_v2\":%u,"
              "\"render_node\":\"%s\",\"render_device_id\":%llu,"
              "\"device_generation\":%llu,\"output_id\":\"%s\","
              "\"output_generation\":%llu,\"driver\":\"%s\",\"driver_date\":\"%s\","
              "\"driver_desc\":\"%s\",\"cookie_id\":\"%016llx\"}",
              xsv_abi_version(), xsv_abi_version_v2(), render_node,
              (unsigned long long)host->render_device_id,
              (unsigned long long)host->device_generation, host->kms.output_id,
              (unsigned long long)host->output_generation, render_driver, render_date,
              render_desc, (unsigned long long)host->cookie_id);
}

static int open_render_node(const char *path, uint64_t *rdev_out, char *driver_name,
                            size_t driver_name_size, char *driver_date,
                            size_t driver_date_size, char *driver_desc,
                            size_t driver_desc_size, char *error, size_t error_size)
{
    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        snprintf(error, error_size, "open %s: %s", path, strerror(errno));
        return -1;
    }
    struct stat metadata;
    if (fstat(fd, &metadata) != 0) {
        snprintf(error, error_size, "stat %s: %s", path, strerror(errno));
        close(fd);
        return -1;
    }
    if (!S_ISCHR(metadata.st_mode)) {
        snprintf(error, error_size, "%s is not a character device", path);
        close(fd);
        return -1;
    }
    *rdev_out = metadata.st_rdev;
    snprintf(driver_name, driver_name_size, "unknown");
    snprintf(driver_date, driver_date_size, "unknown");
    snprintf(driver_desc, driver_desc_size, "unknown");
    drmVersion *version = drmGetVersion(fd);
    if (version != NULL) {
        if (version->name != NULL) {
            snprintf(driver_name, driver_name_size, "%s", version->name);
        }
        if (version->date != NULL) {
            snprintf(driver_date, driver_date_size, "%s", version->date);
        }
        if (version->desc != NULL) {
            snprintf(driver_desc, driver_desc_size, "%s", version->desc);
        }
        drmFreeVersion(version);
    }
    return fd;
}

static int host_create_instance(host_state *host, const char *render_node,
                                uint64_t device_generation,
                                char *driver_name, size_t driver_name_size,
                                char *driver_date, size_t driver_date_size,
                                char *driver_desc, size_t driver_desc_size)
{
    char error[256];
    uint64_t render_rdev = 0;
    int render_fd =
        open_render_node(render_node, &render_rdev, driver_name, driver_name_size,
                         driver_date, driver_date_size, driver_desc, driver_desc_size,
                         error, sizeof(error));
    if (render_fd < 0) {
        return -2;
    }
    host->device_generation = device_generation;
    host->render_device_id = render_rdev;
    snprintf(host->render_node_path, sizeof(host->render_node_path), "%s", render_node);

    xsv_format_v2 formats[2];
    memset(formats, 0, sizeof(formats));
    for (int index = 0; index < 2; index++) {
        formats[index].size = sizeof(xsv_format_v2);
        formats[index].abi_version = XSV_ABI_VERSION_V2;
        formats[index].fourcc =
            index == 0 ? DRM_FORMAT_XRGB8888 : DRM_FORMAT_ARGB8888;
        formats[index].plane_count = 1;
        formats[index].modifier = 0;
        formats[index].color_model = 1;
        formats[index].color_range = 1;
        formats[index].sync_modes =
            host->timeline ? (1u | 2u | 4u) : (1u | 2u);
    }
    uint8_t cookie[32];
    fresh_cookie(cookie);
    host->cookie_id = cookie_fingerprint(cookie);

    xsv_config_v2 config;
    memset(&config, 0, sizeof(config));
    config.size = sizeof(config);
    config.abi_version = XSV_ABI_VERSION_V2;
    config.flags = 0;
    config.root_width = 1024;
    config.root_height = 768;
    config.max_clients = 8;
    config.max_windows = 256;
    config.max_pixmaps = 256;
    config.max_bytes = 16777216;
    config.max_pending_events = 256;
    config.max_fds = 32;
    config.max_xwm_resources = 64;
    config.max_request_units = 4096;
    config.max_output_bytes = 262144;
    config.max_queued_input = 64;
    config.cookie_len = 32;
    config.format_count = 2;
    config.reserved = 0;
    config.enabled_profiles = host->profiles;
    config.max_buffer_bytes = 67108864;
    config.cookie = cookie;
    config.formats = formats;

    xsv_gpu_config_v2 gpu;
    memset(&gpu, 0, sizeof(gpu));
    gpu.size = sizeof(gpu);
    gpu.abi_version = XSV_ABI_VERSION_V2;
    gpu.render_node_fd = render_fd;
    gpu.reserved = 0;
    gpu.device_generation = device_generation;

    host->inst = NULL;
    xsv_status_v2 status = xsv_create_gpu_v2(&config, &gpu, &host->inst);
    close(render_fd);
    if (status != XSV_V2_OK || host->inst == NULL) {
        host_fail("xsv_create_gpu_v2 returned %d (profiles=0x%llx timeline=%s)",
                  (int)status, (unsigned long long)host->profiles,
                  host->timeline ? "on" : "off");
    }
    host->poll_fd = xsv_poll_fd(host->inst);
    if (host->poll_fd < 0) {
        host_fail("xsv_poll_fd returned %d", host->poll_fd);
    }
    host->instance_generation_known = 0;
    host->instance_generation = 0;
    memset(host->surfaces, 0, sizeof(host->surfaces));
    host->pending_request_count = 0;
    host->have_current = 0;
    host->current_is_frame = 0;
    host->fallback_next_requested = 0;
    host->fallback_pending = 0;
    host->fallback_awaiting_frame = 0;
    host->fallback_frame_seen = 0;
    host->test_only_checked = 0;
    host->test_only_rejected = 0;
    host->probe_count = 0;
    host->last_probe_ok = 1;
    host->last.is_buffer = 0;
    host->last.confirmed = 0;
    host->last.serial = 0;
    host->next_xid = 1;
    host->next_present_serial = 1;
    memset(&host->event_storage, 0, sizeof(host->event_storage));
    host->event_storage.host = host;
    host->client_events = &host->event_storage;

    int client_fd = -1;
    int server_fd = wire_socketpair(&client_fd);
    int xwm_client_fd = -1;
    int xwm_server_fd = wire_socketpair(&xwm_client_fd);
    status = xsv_adopt_client_v2(host->inst, xwm_server_fd, XSV_CLIENT_XWM);
    if (status != XSV_V2_OK) {
        host_fail("xsv_adopt_client_v2(XWM) returned %d", (int)status);
    }
    wire_init(&host->xwm_client_storage, xwm_client_fd, host_pump, host,
              client_event_callback, &host->event_storage);
    host->xwm_client = &host->xwm_client_storage;
    if (wire_setup(host->xwm_client, (const uint8_t *)"", 0, (const uint8_t *)"", 0) !=
        1) {
        host_fail("XWM Setup failed");
    }
    status = xsv_adopt_client_v2(host->inst, server_fd, XSV_CLIENT_APPLICATION);
    if (status != XSV_V2_OK) {
        host_fail("xsv_adopt_client_v2 returned %d", (int)status);
    }
    wire_init(&host->client_storage, client_fd, host_pump, host,
              client_event_callback, host->client_events);
    host->client = &host->client_storage;
    wire_client *client = host->client;
    if (wire_setup(client, (const uint8_t *)"MIT-MAGIC-COOKIE-1", 18, cookie, 32) != 1) {
        host_fail("authenticated application Setup failed");
    }
    if (client->depth32_visual.present) {
        host->depth32_visual_present = 1;
    } else {
        host->depth32_visual_present = 0;
    }

    uint8_t dri3_major = 0;
    uint8_t present_major = 0;
    uint8_t sync_major = 0;
    if (!wire_query_extension(client, "DRI3", &dri3_major) ||
        !wire_query_extension(client, "Present", &present_major) ||
        !wire_query_extension(client, "SYNC", &sync_major)) {
        host_fail("DRI3/Present/SYNC discovery incomplete");
    }
    host->dri3_major = dri3_major;
    host->present_major = present_major;
    host->sync_major = sync_major;
    uint32_t dri3_wanted_minor = host->timeline ? 4 : 2;
    uint32_t present_wanted_minor = host->timeline ? 4 : 2;
    wire_query_version(client, dri3_major, 1, dri3_wanted_minor, NULL, &host->dri3_minor);
    wire_query_version(client, present_major, 1, present_wanted_minor, NULL,
                       &host->present_minor);
    uint8_t sync_negotiated_major = 0;
    uint8_t sync_negotiated_minor = 0;
    wire_sync_initialize(client, sync_major, 3, 1, &sync_negotiated_major,
                         &sync_negotiated_minor);
    host->sync_minor = sync_negotiated_minor;
    if (dri3_major != 0 && host->dri3_minor != dri3_wanted_minor) {
        host_fail("DRI3 negotiated 1.%u, want 1.%u", host->dri3_minor,
                  dri3_wanted_minor);
    }
    if (host->present_minor != present_wanted_minor) {
        host_fail("Present negotiated 1.%u, want 1.%u", host->present_minor,
                  present_wanted_minor);
    }
    if (sync_negotiated_major < 3) {
        host_fail("SYNC negotiated %u.%u, want 3.1", sync_negotiated_major,
                  host->sync_minor);
    }
    int opened_fd = -1;
    uint32_t drm_major = 0;
    uint32_t drm_minor = 0;
    if (wire_dri3_open(client, dri3_major, client->root, 0, &opened_fd, &drm_major,
                       &drm_minor) != 0) {
        host_fail("DRI3.Open failed");
    }
    struct stat opened_stat;
    if (fstat(opened_fd, &opened_stat) != 0) {
        host_fail("stat DRI3.Open fd: %s", strerror(errno));
    }
    host->dri3_open_rdev_match = opened_stat.st_rdev == host->render_device_id;
    close(opened_fd);
    if (!host->dri3_open_rdev_match) {
        host_fail("DRI3.Open fd rdev %llu does not match authorized render node %llu",
                  (unsigned long long)opened_stat.st_rdev,
                  (unsigned long long)host->render_device_id);
    }
    if (wire_present_query_capabilities(client, present_major, client->root,
                                        &host->present_capabilities) != 0) {
        host_fail("Present.QueryCapabilities failed");
    }
    uint32_t expected_capabilities = host->timeline ? 18u : 2u;
    if (host->present_capabilities != expected_capabilities) {
        host_fail("Present capabilities %u, want %u",
                  host->present_capabilities, expected_capabilities);
    }
    if ((host->profiles & PROFILE_RENDER_ARGB) != 0 && !host->depth32_visual_present) {
        host_fail("render_argb selected but Setup advertises no depth-32 visual");
    }
    emit_runtime_identity(host, render_node, driver_name, driver_date, driver_desc);
    host_emit(host,
              "{\"kind\":\"capability\",\"enabled_profiles\":%llu,"
              "\"timeline\":%s,\"formats\":[{\"fourcc\":%u,\"plane_count\":1,"
              "\"modifier\":0,\"color_model\":1,\"color_range\":1,\"sync_modes\":%u},"
              "{\"fourcc\":%u,\"plane_count\":1,\"modifier\":0,\"color_model\":1,"
              "\"color_range\":1,\"sync_modes\":%u}],"
              "\"dri3\":{\"major\":1,\"minor\":%u},\"present\":{\"major\":1,\"minor\":%u,"
              "\"capabilities\":%u},\"sync\":{\"major\":3,\"minor\":%u},"
              "\"dri3_open_rdev_match\":true,\"depth32_visual\":%s}",
              (unsigned long long)host->profiles, host->timeline ? "true" : "false",
              DRM_FORMAT_XRGB8888, formats[0].sync_modes, DRM_FORMAT_ARGB8888,
              formats[1].sync_modes, host->dri3_minor, host->present_minor,
              host->present_capabilities, host->sync_minor,
              host->depth32_visual_present ? "true" : "false");
    host_pass("capability: profiles=0x%llx DRI3=1.%u Present=1.%u caps=%u "
              "SYNC=3.%u formats=XRGB8888+ARGB8888 linear",
              (unsigned long long)host->profiles, host->dri3_minor,
              host->present_minor, host->present_capabilities, host->sync_minor);
    return 0;
}

static void host_stop_instance(host_state *host, const char *reason)
{
    if (host->inst == NULL) {
        return;
    }
    if (host->pending.active) {
        resolve_uncertain_flip(host, reason);
    }
    uint64_t stop_time = monotonic_ns();
    if (host->output_open && host->have_current) {
        char error[256];
        int release_fd = -1;
        if (kms_stop_scanout(&host->kms, 0, &stop_time, &release_fd, error,
                             sizeof(error)) != 0) {
            host_fail("stop scanout: %s", error);
        }
        int settle_status;
        if (host->current_is_frame) {
            settle_status = settle_lease(host, 1, host->current_token, XSV_BUFFER_PRESENTED, -1);
            if (release_fd >= 0) {
                close(release_fd);
            }
        } else {
            settle_status = settle_lease(host, 0, host->current_token,
                                         XSV_BUFFER_PRESENTED, release_fd);
        }
        emit_reader_end(host, host->current_is_frame, host->current_token, reason,
                        host->current_commit_sequence, stop_time, settle_status);
        kms_framebuffer_release(&host->kms, &host->kms.current);
        host->have_current = 0;
    }
    if (xsv_stop(host->inst) != XSV_OK) {
        host_fail("xsv_stop failed");
    }
}

/* --------------------------------------------------------------- scenarios */

static void scenario_animation(host_state *host)
{
    static const uint32_t colors[] = {0x1122ccu, 0x22cc44u, 0xcc8822u, 0xaa33aau};
    uint32_t width = 160;
    uint32_t height = 120;
    uint32_t window =
        client_create_top_level(host, 0, 0, width, height, 24);
    host->probe_count = 1;
    host->probes[0].label[0] = '\0';
    snprintf(host->probes[0].label, sizeof(host->probes[0].label), "animation-center");
    host->probes[0].pixel_x = width / 2;
    host->probes[0].pixel_y = height / 2;
    uint64_t previous_frame_sequence = 0;
    uint64_t previous_commit = 0;
    for (size_t index = 0; index < sizeof(colors) / sizeof(colors[0]); index++) {
        host->probes[0].rgb = colors[index];
        present_result_info outcome = client_present_dmabuf(
            host, window, host->kms.fd, width, height, 24, colors[index], 0, 0);
        if (outcome.error != 0 || outcome.covered || !outcome.is_buffer ||
            !outcome.presented) {
            host_fail("animation frame %zu did not present a GPU buffer (error=%d covered=%d "
                      "buffer=%d presented=%d)",
                      index, outcome.error, outcome.covered, outcome.is_buffer,
                      outcome.presented);
        }
        if (outcome.info.frame_sequence <= previous_frame_sequence ||
            outcome.info.commit_sequence <= previous_commit) {
            host_fail("animation frame %zu did not advance frame/commit sequence",
                      index);
        }
        if (!outcome.info.full_damage) {
            host_fail("animation frame %zu did not carry full-Surface damage", index);
        }
        previous_frame_sequence = outcome.info.frame_sequence;
        previous_commit = outcome.info.commit_sequence;
    }
    host->probe_count = 0;
    client_destroy_top_level(host, window);
    host_pass("scenario-animation: %zu changing frames presented with full damage",
              sizeof(colors) / sizeof(colors[0]));
}

static int wait_surface_resized(host_state *host, const void *context)
{
    const uint32_t *xid = context;
    surface_record *surface = find_surface_by_xid(host, *xid);
    return surface != NULL && surface->announced && surface->width == 240 &&
           surface->height == 180;
}

static void scenario_resize(host_state *host)
{
    uint32_t window = client_create_top_level(host, 0, 0, 160, 120, 24);
    host->probe_count = 1;
    snprintf(host->probes[0].label, sizeof(host->probes[0].label), "resize-center");
    host->probes[0].rgb = 0x33aa55u;
    host->probes[0].pixel_x = 80;
    host->probes[0].pixel_y = 60;
    present_result_info first = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x33aa55u, 0, 0);
    if (first.error != 0 || !first.is_buffer || !first.presented) {
        host_fail("resize baseline frame did not present");
    }
    wire_configure_size(host->client, window, 240, 180);
    int error = wire_roundtrip(host->client);
    if (error != 0) {
        host_fail("ConfigureWindow X error %d", error);
    }
    wait_for(host, wait_surface_resized, &window, 4000, "resized SURFACE_UPSERT");
    host->probes[0].rgb = 0xcc3355u;
    host->probes[0].pixel_x = 120;
    host->probes[0].pixel_y = 90;
    present_result_info resized = client_present_dmabuf(
        host, window, host->kms.fd, 240, 180, 24, 0xcc3355u, 0, 0);
    if (resized.error != 0 || !resized.is_buffer || !resized.presented) {
        host_fail("resized frame did not present");
    }
    if (resized.info.width != 240 || resized.info.height != 180) {
        host_fail("resized frame is %ux%u, want 240x180", resized.info.width,
                  resized.info.height);
    }
    if (!resized.info.full_damage) {
        host_fail("first frame after resize did not carry full-Surface damage");
    }
    host->probe_count = 0;
    client_destroy_top_level(host, window);
    host_pass("scenario-resize: 160x120 -> 240x180 presented with full damage");
}

static void scenario_subwindow(host_state *host)
{
    uint32_t window = client_create_top_level(host, 0, 0, 160, 120, 24);
    uint32_t child = alloc_xid(host);
    wire_create_window(host->client, child, window, 24, 24, 24, 48, 48, 0);
    uint32_t gc = alloc_xid(host);
    wire_create_gc(host->client, gc, child, 0x00ff0000u);
    wire_poly_fill_rectangle(host->client, child, gc, 0, 0, 48, 48);
    wire_map_window(host->client, child);
    int error = wire_roundtrip(host->client);
    if (error != 0) {
        host_fail("child map/draw X error %d", error);
    }
    host->probe_count = 2;
    snprintf(host->probes[0].label, sizeof(host->probes[0].label), "child-center");
    host->probes[0].pixel_x = 32;
    host->probes[0].pixel_y = 32;
    host->probes[0].rgb = 0xff0000u;
    snprintf(host->probes[1].label, sizeof(host->probes[1].label), "parent-outside-child");
    host->probes[1].pixel_x = 4;
    host->probes[1].pixel_y = 4;
    host->probes[1].rgb = 0x2266ffu;
    present_result_info outcome = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x2266ffu, 0, 0);
    if (outcome.error != 0 || !outcome.is_buffer || !outcome.presented) {
        host_fail("subwindow parent frame did not present");
    }
    if (!host->last_probe_ok) {
        host_fail("child subwindow was not composed into the top-level snapshot");
    }
    host->probe_count = 0;
    client_destroy_top_level(host, window);
    host_pass("scenario-subwindow: child block preserved in complete top-level snapshot");
}

static void scenario_expose(host_state *host)
{
    uint32_t app_window = client_create_top_level(host, 0, 0, 160, 120, 24);
    present_result_info baseline = client_present_dmabuf(
        host, app_window, host->kms.fd, 160, 120, 24, 0x2244ccu, 0, 0);
    if (baseline.error != 0 || !baseline.is_buffer || !baseline.presented) {
        host_fail("expose baseline frame did not present");
    }
    uint32_t cover_window = client_create_top_level(host, 0, 0, 160, 120, 24);
    present_result_info cover = client_present_dmabuf(
        host, cover_window, host->kms.fd, 160, 120, 24, 0xcc4422u, 0, 0);
    if (cover.error != 0 || !cover.is_buffer || !cover.presented) {
        host_fail("covering frame did not present");
    }
    host->probe_count = 1;
    snprintf(host->probes[0].label, sizeof(host->probes[0].label), "covered-center");
    host->probes[0].pixel_x = 80;
    host->probes[0].pixel_y = 60;
    host->probes[0].rgb = 0x33ff77u;
    present_result_info covered = client_present_dmabuf(
        host, app_window, host->kms.fd, 160, 120, 24, 0x33ff77u, 0, 0);
    if (covered.error != 0 || !covered.covered) {
        host_fail("covered update was not recorded as covered (error=%d covered=%d)",
                  covered.error, covered.covered);
    }
    uint64_t covered_token = host->last_covered_token;
    if (covered_token == 0) {
        host_fail("covered update did not expose its token");
    }
    host->probe_count = 0;
    wire_unmap_window(host->client, cover_window);
    int error = wire_roundtrip(host->client);
    if (error != 0) {
        host_fail("UnmapWindow X error %d", error);
    }
    host->probe_count = 1;
    snprintf(host->probes[0].label, sizeof(host->probes[0].label), "exposed-center");
    host->probes[0].pixel_x = 80;
    host->probes[0].pixel_y = 60;
    host->probes[0].rgb = 0x77dd33u;
    present_result_info exposed = client_present_dmabuf(
        host, app_window, host->kms.fd, 160, 120, 24, 0x77dd33u, 0, 0);
    if (exposed.error != 0 || !exposed.is_buffer || !exposed.presented) {
        host_fail("exposed frame did not present (error=%d buffer=%d presented=%d)",
                  exposed.error, exposed.is_buffer, exposed.presented);
    }
    host->probe_count = 0;
    client_destroy_top_level(host, cover_window);
    client_destroy_top_level(host, app_window);
    host_pass("scenario-expose: covered update not presented; frame presented after "
              "cover unmapped");
}

static void scenario_argb(host_state *host)
{
    if (!host->depth32_visual_present) {
        host_emit(host,
                  "{\"kind\":\"missing_evidence\",\"scenario\":\"argb\","
                  "\"reason\":\"no depth-32 ARGB visual\"}");
        host_fail("argb scenario requested without depth-32 visual");
    }
    uint32_t window = client_create_top_level(host, 0, 0, 96, 96, 32);
    host->probe_count = 1;
    snprintf(host->probes[0].label, sizeof(host->probes[0].label), "argb-center");
    host->probes[0].pixel_x = 48;
    host->probes[0].pixel_y = 48;
    host->probes[0].rgb = 0x804020u;
    present_result_info outcome = client_present_dmabuf(
        host, window, host->kms.fd, 96, 96, 32, 0x804020u, 0xff, 0);
    if (outcome.error != 0 || !outcome.is_buffer || !outcome.presented) {
        host_fail("ARGB depth-32 frame did not present (error=%d buffer=%d presented=%d)",
                  outcome.error, outcome.is_buffer, outcome.presented);
    }
    if (outcome.info.fourcc != DRM_FORMAT_ARGB8888) {
        host_fail("ARGB frame fourcc 0x%x, want ARGB8888 0x%x", outcome.info.fourcc,
                  DRM_FORMAT_ARGB8888);
    }
    host->probe_count = 0;
    client_destroy_top_level(host, window);
    host_pass("scenario-argb: depth-32 ARGB8888 buffer presented on primary plane");
}

static void scenario_fallback(host_state *host)
{
    uint32_t window = client_create_top_level(host, 0, 0, 160, 120, 24);
    host->probe_count = 1;
    snprintf(host->probes[0].label, sizeof(host->probes[0].label), "fallback-base");
    host->probes[0].pixel_x = 80;
    host->probes[0].pixel_y = 60;
    host->probes[0].rgb = 0x4466ccu;
    present_result_info baseline = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x4466ccu, 0, 0);
    if (baseline.error != 0 || !baseline.is_buffer || !baseline.presented) {
        host_fail("fallback baseline frame did not present");
    }
    int before_fallback_seen = host->fallback_frame_seen;
    present_result_info fallback = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0xccaa22u, 0, 1);
    if (fallback.error != 0 || !fallback.fallback || !fallback.presented) {
        host_fail("on-demand CPU fallback did not present a FRAME (error=%d fallback=%d "
                  "presented=%d)",
                  fallback.error, fallback.fallback, fallback.presented);
    }
    if (host->fallback_frame_seen == before_fallback_seen) {
        host_fail("fallback frame marker did not advance");
    }
    if (fallback.info.frame_sequence != host->fallback_frame_sequence) {
        host_fail("fallback FRAME sequence mismatch");
    }
    if (!fallback.info.full_damage) {
        host_fail("fallback FRAME did not carry full-Surface damage");
    }
    host->probe_count = 1;
    host->probes[0].rgb = 0x22cc88u;
    present_result_info after = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x22cc88u, 0, 0);
    if (after.error != 0 || !after.is_buffer || !after.presented) {
        host_fail("native frame after fallback did not present");
    }
    host->probe_count = 0;
    client_destroy_top_level(host, window);
    host_pass("scenario-fallback: xsv_buffer_fallback_v2 produced a presented FRAME and "
              "native animation resumed");
}

static void scenario_uncertain_flip(host_state *host)
{
    uint32_t window = client_create_top_level(host, 0, 0, 160, 120, 24);
    host->probe_count = 1;
    snprintf(host->probes[0].label, sizeof(host->probes[0].label),
             "uncertain-flip-center");
    host->probes[0].pixel_x = 80;
    host->probes[0].pixel_y = 60;
    host->probes[0].rgb = 0x2266ccu;
    present_result_info baseline = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x2266ccu, 0, 0);
    if (baseline.error != 0 || !baseline.is_buffer || !baseline.presented) {
        host_fail("uncertain-flip baseline frame did not present");
    }
    uint64_t baseline_commit = baseline.info.commit_sequence;
    uint64_t baseline_token = baseline.info.token;

    /* Case 1: accepted commit, lost completion event, buffer still scanning. */
    int before_presented = host->presented_count;
    int before_authority = host->authority_count;
    host->kms.fault_drop_flip_event = 1;
    host->probes[0].rgb = 0xcc2266u;
    present_result_info lost = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0xcc2266u, 0, 0);
    if (lost.error != 0 || !lost.uncertain || lost.presented) {
        host_fail("lost flip event did not stay uncertain (error=%d uncertain=%d "
                  "presented=%d)",
                  lost.error, lost.uncertain, lost.presented);
    }
    if (!host->pending.active || !host->kms.commit_pending) {
        host_fail("lost flip event did not freeze the output");
    }
    if (host->pending.commit_sequence != baseline_commit + 1) {
        host_fail("uncertain commit %llu, want %llu",
                  (unsigned long long)host->pending.commit_sequence,
                  (unsigned long long)(baseline_commit + 1));
    }
    if (!host->pending.scanout_verified) {
        host_fail("accepted commit was not verified as scanning");
    }
    uint64_t uncertain_token = host->pending.token;
    uint32_t uncertain_fb = host->pending.frame.fb_id;
    int uncertain_fence = host->pending.release_fd;
    if (token_is_settled(host, uncertain_token) ||
        token_is_settled(host, baseline_token)) {
        host_fail("reader lease was returned while flip result was unknown");
    }
    if (uncertain_fence < 0 || fcntl(uncertain_fence, F_GETFD) < 0) {
        host_fail("release fence was not retained for the uncertain commit");
    }
    if (uncertain_fb == 0 || !host->pending.frame.owned) {
        host_fail("framebuffer was not retained for the uncertain commit");
    }
    if (host->presented_count != before_presented ||
        host->authority_count != before_authority) {
        host_fail("uncertain commit counted as a presented authority record");
    }

    /* A subsequent present must be blocked without a new KMS commit. */
    uint64_t frozen_sequence = host->kms.accepted_commit_sequence;
    host->probes[0].rgb = 0x22cc66u;
    present_result_info blocked = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x22cc66u, 0, 0);
    if (blocked.error != 0 || !blocked.blocked) {
        host_fail("present while frozen was not blocked (error=%d blocked=%d)",
                  blocked.error, blocked.blocked);
    }
    if (host->kms.accepted_commit_sequence != frozen_sequence) {
        host_fail("frozen output accepted commit %llu",
                  (unsigned long long)host->kms.accepted_commit_sequence);
    }
    char error[256];
    int still_scanning = 0;
    if (kms_verify_pending_scanout(&host->kms, uncertain_fb, &still_scanning, error,
                                   sizeof(error)) != 0) {
        host_fail("verify scanout while frozen: %s", error);
    }
    if (!still_scanning) {
        host_fail("pending framebuffer stopped scanning before resolution");
    }
    uint64_t blocked_token = host->last_blocked_token;
    if (token_is_settled(host, blocked_token)) {
        host_fail("blocked present lease settled while output frozen");
    }

    resolve_uncertain_flip(host, "scenario_uncertain_flip");
    if (host->pending.active || host->kms.commit_pending) {
        host_fail("lost-event uncertain flip did not clear after scanout stop");
    }
    if (!token_is_settled(host, uncertain_token) ||
        !token_is_settled(host, blocked_token) ||
        !token_is_settled(host, baseline_token)) {
        host_fail("held leases were not settled after verified scanout stop");
    }
    if (host->last_authority_flip != FLIP_UNKNOWN || host->last.confirmed) {
        host_fail("lost-event authority record recorded a physical success");
    }
    if (host->kms.accepted_commit_sequence != frozen_sequence) {
        host_fail("resolution unexpectedly accepted a new commit");
    }
    int scanning_after_stop = 1;
    if (kms_verify_pending_scanout(&host->kms, uncertain_fb, &scanning_after_stop, error,
                                   sizeof(error)) != 0) {
        host_fail("verify scanout after stop: %s", error);
    }
    if (scanning_after_stop) {
        host_fail("uncertain framebuffer still scanning after verified stop");
    }

    /* A normal matching flip still settles after the uncertain commit. */
    host->probes[0].rgb = 0x66cc22u;
    present_result_info resumed = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x66cc22u, 0, 0);
    if (resumed.error != 0 || !resumed.is_buffer || !resumed.presented) {
        host_fail("normal flip after uncertain resolution did not present");
    }
    if (resumed.info.commit_sequence != frozen_sequence + 1) {
        host_fail("resumed commit %llu, want %llu",
                  (unsigned long long)resumed.info.commit_sequence,
                  (unsigned long long)(frozen_sequence + 1));
    }
    uint64_t resumed_token = resumed.info.token;

    /* Case 2: the flip completion arrives late and resolves authoritatively. */
    host->kms.fault_defer_flip_event = 1;
    host->probes[0].rgb = 0xcc66aau;
    present_result_info delayed = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0xcc66aau, 0, 0);
    if (delayed.error != 0 || !delayed.uncertain || delayed.presented) {
        host_fail("delayed flip event did not stay uncertain (error=%d uncertain=%d "
                  "presented=%d)",
                  delayed.error, delayed.uncertain, delayed.presented);
    }
    if (!host->pending.active) {
        host_fail("delayed flip event did not hold pending state");
    }
    uint64_t delayed_commit = host->pending.commit_sequence;
    uint64_t delayed_token = host->pending.token;
    if (delayed_commit != resumed.info.commit_sequence + 1) {
        host_fail("delayed commit %llu, want %llu",
                  (unsigned long long)delayed_commit,
                  (unsigned long long)(resumed.info.commit_sequence + 1));
    }
    resolve_uncertain_flip(host, "scenario_uncertain_flip");
    if (host->pending.active || host->kms.commit_pending) {
        host_fail("delayed-event uncertain flip did not resolve");
    }
    if (host->last_authority_flip != FLIP_SUCCESS || !host->last.confirmed) {
        host_fail("late authoritative flip completion did not confirm presentation");
    }
    if (!host->have_current || host->current_token != delayed_token ||
        host->current_commit_sequence != delayed_commit) {
        host_fail("late-resolved frame was not promoted to current scanout");
    }
    if (!token_is_settled(host, resumed_token) ||
        token_is_settled(host, delayed_token)) {
        host_fail("late resolution settled the wrong reader lease");
    }

    host->probe_count = 0;
    client_destroy_top_level(host, window);
    host_pass("scenario-uncertain-flip: lost and delayed completion events froze the "
              "output, retained fence/framebuffer/lease, blocked commits, and only "
              "settled after late completion or verified scanout stop; normal flip "
              "resumed at commit %llu",
              (unsigned long long)resumed.info.commit_sequence);
}

static scenario_result scenario_cross_gpu(host_state *host, drm_device_info *devices,
                                          int device_count, int target_device)
{
    int second_device = -1;
    for (int index = 0; index < device_count; index++) {
        if (index == target_device || !devices[index].has_card ||
            !devices[index].has_render) {
            continue;
        }
        second_device = index;
        break;
    }
    if (second_device < 0) {
        host_emit(host,
                  "{\"kind\":\"missing_evidence\",\"scenario\":\"cross-gpu\","
                  "\"reason\":\"no second DRM device with card and render node\"}");
        host_observe("cross-gpu: missing evidence (no second DRM device)");
        return SCENARIO_MISSING;
    }
    int second_fd = open(devices[second_device].card_path, O_RDWR | O_CLOEXEC);
    if (second_fd < 0) {
        host_emit(host,
                  "{\"kind\":\"missing_evidence\",\"scenario\":\"cross-gpu\","
                  "\"reason\":\"second DRM card not accessible\",\"card\":\"%s\"}",
                  devices[second_device].card_path);
        host_observe("cross-gpu: missing evidence (second card not accessible)");
        return SCENARIO_MISSING;
    }
    uint32_t window = client_create_top_level(host, 0, 0, 160, 120, 24);
    host->probe_count = 1;
    snprintf(host->probes[0].label, sizeof(host->probes[0].label), "cross-gpu-base");
    host->probes[0].pixel_x = 80;
    host->probes[0].pixel_y = 60;
    host->probes[0].rgb = 0x3355ddu;
    present_result_info baseline = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x3355ddu, 0, 0);
    if (baseline.error != 0 || !baseline.is_buffer || !baseline.presented) {
        close(second_fd);
        host_fail("cross-gpu baseline frame did not present");
    }
    host->probes[0].rgb = 0xdd5533u;
    present_result_info cross = client_present_dmabuf(
        host, window, second_fd, 160, 120, 24, 0xdd5533u, 0, 0);
    if (cross.error != 0) {
        host_emit(host,
                  "{\"kind\":\"cross_gpu\",\"target_device_id\":%llu,"
                  "\"source_device_id\":%llu,\"outcome\":\"source_import_error\","
                  "\"x_error\":%d,\"previous_content_preserved\":true}",
                  (unsigned long long)host->render_device_id,
                  (unsigned long long)devices[second_device].card_rdev, cross.error);
        host_observe("cross-gpu: source import failed with X error %d; previous content "
                     "preserved",
                     cross.error);
        present_result_info recovery = client_present_dmabuf(
            host, window, host->kms.fd, 160, 120, 24, 0x33dd66u, 0, 0);
        if (recovery.error != 0 || !recovery.is_buffer || !recovery.presented) {
            close(second_fd);
            host_fail("cross-gpu recovery frame did not present");
        }
        host->probe_count = 0;
        close(second_fd);
        client_destroy_top_level(host, window);
        host_emit(host,
                  "{\"kind\":\"missing_evidence\",\"scenario\":\"cross-gpu\","
                  "\"reason\":\"source import failed with an X error; no fallback frame "
                  "was observed\",\"recovery_presented\":true}");
        host_observe("cross-gpu: import error preserved previous content; cross-GPU "
                     "fallback sample missing");
        return SCENARIO_MISSING;
    }
    if (!cross.presented) {
        close(second_fd);
        host_fail("cross-gpu candidate did not reach physical presentation");
    }
    const char *outcome_name = cross.is_buffer ? "gpu_buffer" : "frame_fallback";
    host_emit(host,
              "{\"kind\":\"cross_gpu\",\"target_device_id\":%llu,"
              "\"source_device_id\":%llu,\"source_card\":\"%s\","
              "\"outcome\":\"%s\",\"native_import\":%s,\"fallback_observed\":%s,"
              "\"physical_presented\":true}",
              (unsigned long long)host->render_device_id,
              (unsigned long long)devices[second_device].card_rdev,
              devices[second_device].card_path, outcome_name,
              cross.is_buffer ? "true" : "false",
              cross.is_buffer ? "false" : "true");
    host_observe("cross-gpu: source on %s -> target %llu presented via %s",
                 devices[second_device].card_path,
                 (unsigned long long)host->render_device_id, outcome_name);
    host->probe_count = 1;
    host->probes[0].rgb = 0x33dd66u;
    present_result_info recovery = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x33dd66u, 0, 0);
    if (recovery.error != 0 || !recovery.is_buffer || !recovery.presented) {
        close(second_fd);
        host_fail("cross-gpu recovery frame did not present");
    }
    host->probe_count = 0;
    close(second_fd);
    client_destroy_top_level(host, window);
    if (cross.is_buffer) {
        host_emit(host,
                  "{\"kind\":\"missing_evidence\",\"scenario\":\"cross-gpu\","
                  "\"reason\":\"second device imported natively; no target import "
                  "failure sample was produced\","
                  "\"native_import_presented\":true}");
        host_observe("cross-gpu: second device native import presented; cross-GPU "
                     "fallback sample missing");
        return SCENARIO_MISSING;
    }
    host_pass("scenario-cross-gpu: second device target mismatch produced a CPU "
              "fallback and native animation resumed");
    return SCENARIO_PASS;
}

static scenario_result scenario_revocation(host_state *host,
                                           drm_device_info *devices,
                                           int device_count, int target_device,
                                           uint64_t *next_device_generation,
                                           uint64_t *next_output_generation)
{
    (void)device_count;
    /* Hold one delivered BUFFER lease as the scanout reader, then revoke the
     * instance and re-authorize with a larger device generation. */
    uint32_t window = client_create_top_level(host, 0, 0, 160, 120, 24);
    present_result_info baseline = client_present_dmabuf(
        host, window, host->kms.fd, 160, 120, 24, 0x66cc22u, 0, 0);
    if (baseline.error != 0 || !baseline.is_buffer || !baseline.presented) {
        host_fail("revocation baseline frame did not present");
    }
    uint64_t held_token = baseline.info.token;
    uint64_t old_instance_generation = baseline.info.instance_generation;
    uint64_t old_device_generation = baseline.info.device_generation;
    uint64_t old_output_generation = baseline.info.output_generation;

    uint64_t stop_time = monotonic_ns();
    char error[256];
    int release_fd = -1;
    if (kms_stop_scanout(&host->kms, 1, &stop_time, &release_fd, error,
                         sizeof(error)) != 0) {
        host_fail("revocation stop scanout: %s", error);
    }
    if (release_fd < 0) {
        host_fail("revocation requires a KMS OUT_FENCE_PTR release fence");
    }
    int wait_fd = dup(release_fd);
    if (wait_fd < 0) {
        host_fail("revocation dup release fence: %s", strerror(errno));
    }
    if (xsv_stop(host->inst) != XSV_OK) {
        host_fail("revocation xsv_stop failed");
    }

    xsv_status_v2 settle =
        xsv_buffer_done_v2(host->inst, held_token, XSV_BUFFER_PRESENTED, release_fd);
    if (settle != XSV_V2_STALE) {
        if (settle == XSV_V2_OK) {
            /* Ownership transferred; do not close release_fd. */
        } else {
            close(release_fd);
        }
        close(wait_fd);
        host_fail("revocation unsignaled release fence returned %d, want STALE",
                  (int)settle);
    }
    xsv_status destroy_before = xsv_destroy(host->inst);
    if (destroy_before != XSV_BUSY) {
        close(wait_fd);
        host_fail("xsv_destroy with unsettled release fence returned %d, want BUSY",
                  (int)destroy_before);
    }
    if (kms_wait_sync_file(wait_fd, 2000, error, sizeof(error)) != 0) {
        host_fail("revocation wait release fence: %s", error);
    }
    close(wait_fd);
    kms_framebuffer_release(&host->kms, &host->kms.current);
    host->have_current = 0;
    for (int round = 0; round < 8; round++) {
        xsv_dispatch(host->inst, 4096);
    }
    xsv_status destroy_after = xsv_destroy(host->inst);
    if (destroy_after != XSV_OK) {
        host_fail("xsv_destroy after release fence returned %d, want OK",
                  (int)destroy_after);
    }
    host->inst = NULL;
    host->poll_fd = -1;
    close(host->client->fd);
    close(host->xwm_client->fd);
    if (host->client->pending_fd_count > 0) {
        close(host->client->pending_fds[0]);
    }
    host->client = NULL;
    host->xwm_client = NULL;
    host->client_events = NULL;

    host_emit(host,
              "{\"kind\":\"revocation\",\"old_instance_generation\":%llu,"
              "\"old_device_generation\":%llu,\"old_output_generation\":%llu,"
              "\"held_token\":%llu,\"release_fence\":\"kms_out_fence\","
              "\"unsignaled_release_status\":\"stale\","
              "\"destroy_before_fence\":\"busy\",\"destroy_after_fence\":\"ok\"}",
              (unsigned long long)old_instance_generation,
              (unsigned long long)old_device_generation,
              (unsigned long long)old_output_generation,
              (unsigned long long)held_token);

    uint64_t new_device_generation = old_device_generation + 1;
    uint64_t new_output_generation = old_output_generation + 1;
    host->output_generation = new_output_generation;
    *next_device_generation = new_device_generation;
    *next_output_generation = new_output_generation;

    char driver_name[64];
    char driver_date[64];
    char driver_desc[256];
    const char *render_node = devices[target_device].render_path;
    int create_status = host_create_instance(
        host, render_node, new_device_generation, driver_name, sizeof(driver_name),
        driver_date, sizeof(driver_date), driver_desc, sizeof(driver_desc));
    if (create_status == -2) {
        host_emit(host,
                  "{\"kind\":\"missing_evidence\",\"scenario\":\"revocation\","
                  "\"reason\":\"render node re-authorization failed\"}");
        return SCENARIO_MISSING;
    }
    xsv_status_v2 old_token_status =
        xsv_buffer_done_v2(host->inst, held_token, XSV_BUFFER_PRESENTED, -1);
    if (old_token_status != XSV_V2_NOT_FOUND) {
        host_fail("old token on new instance returned %d, want NOT_FOUND",
                  (int)old_token_status);
    }
    host_emit(host,
              "{\"kind\":\"negative_check\",\"case\":\"old_token_on_new_generation\","
              "\"token\":%llu,\"status\":\"not_found\",\"pass\":true}",
              (unsigned long long)held_token);
    host_pass("revocation: old token isolated on new instance (NOT_FOUND)");

    uint32_t new_window = client_create_top_level(host, 0, 0, 160, 120, 24);
    present_result_info new_frame = client_present_dmabuf(
        host, new_window, host->kms.fd, 160, 120, 24, 0x22cc44u, 0, 0);
    if (new_frame.error != 0 || !new_frame.is_buffer || !new_frame.presented) {
        host_fail("new generation frame did not present (error=%d buffer=%d presented=%d)",
                  new_frame.error, new_frame.is_buffer, new_frame.presented);
    }
    if (new_frame.info.device_generation != new_device_generation) {
        host_fail("new frame device generation %llu, want %llu",
                  (unsigned long long)new_frame.info.device_generation,
                  (unsigned long long)new_device_generation);
    }
    if (new_frame.info.output_generation != new_output_generation) {
        host_fail("new frame output generation %llu, want %llu",
                  (unsigned long long)new_frame.info.output_generation,
                  (unsigned long long)new_output_generation);
    }
    if (new_frame.info.instance_generation == old_instance_generation) {
        host_fail("new instance reused old instance generation");
    }
    client_destroy_top_level(host, new_window);
    host_pass("scenario-revocation: new instance generation %llu with device generation "
              "%llu presented",
              (unsigned long long)new_frame.info.instance_generation,
              (unsigned long long)new_device_generation);
    return SCENARIO_PASS;
}

/* ------------------------------------------------------------------- main */

static void cleanup_active_output(void)
{
    if (g_active_host == NULL || !g_active_host->output_open) {
        return;
    }
    char error[256];
    kms_stop_scanout(&g_active_host->kms, 0, NULL, NULL, error, sizeof(error));
    kms_close_output(&g_active_host->kms);
    g_active_host->output_open = 0;
}

static void print_usage(void)
{
    printf(
        "Usage: gpu-host [options]\n"
        "  --render-node PATH   authorized DRM render node (default: auto)\n"
        "  --card PATH          KMS card node for the physical output (default: paired card)\n"
        "  --no-timeline        create the GPU instance without present_timeline (DRI3/Present 1.2)\n"
        "  --profiles MASK      explicit enabled_profiles mask (default 0x3f with timeline)\n"
        "  --scenario NAME      all|animation|resize|subwindow|expose|argb|fallback|uncertain-flip|cross-gpu|revocation\n"
        "  --record PATH        write JSON-lines evidence to PATH\n"
        "  --no-test-only       skip the live TEST_ONLY negative commit\n"
        "  --self-test-negatives  run evidence validator negatives without a GPU\n"
        "  --help               show this help\n");
}

typedef struct {
    char name[64];
    scenario_result result;
} scenario_summary;

static const char *scenario_result_name(scenario_result result)
{
    switch (result) {
    case SCENARIO_PASS:
        return "pass";
    case SCENARIO_FAIL:
        return "fail";
    case SCENARIO_MISSING:
        return "missing_evidence";
    default:
        return "unknown";
    }
}

static int scenario_requested(char requested[][64], int requested_count, const char *name)
{
    int all = 0;
    for (int index = 0; index < requested_count; index++) {
        if (strcmp(requested[index], "all") == 0) {
            all = 1;
        } else if (strcmp(requested[index], name) == 0) {
            return 1;
        }
    }
    return all;
}

int main(int argc, char **argv)
{
    const char *render_argument = NULL;
    const char *card_argument = NULL;
    const char *record_path = NULL;
    int timeline = 1;
    int explicit_profiles = 0;
    uint64_t profiles = 0;
    int run_test_only = 1;
    int self_test_only = 0;
    char requested[16][64];
    int requested_count = 0;

    for (int index = 1; index < argc; index++) {
        const char *argument = argv[index];
        if (strcmp(argument, "--help") == 0 || strcmp(argument, "-h") == 0) {
            print_usage();
            return 0;
        }
        if (strcmp(argument, "--render-node") == 0 && index + 1 < argc) {
            render_argument = argv[++index];
        } else if (strcmp(argument, "--card") == 0 && index + 1 < argc) {
            card_argument = argv[++index];
        } else if (strcmp(argument, "--record") == 0 && index + 1 < argc) {
            record_path = argv[++index];
        } else if (strcmp(argument, "--no-timeline") == 0) {
            timeline = 0;
        } else if (strcmp(argument, "--no-test-only") == 0) {
            run_test_only = 0;
        } else if (strcmp(argument, "--self-test-negatives") == 0) {
            self_test_only = 1;
        } else if (strcmp(argument, "--profiles") == 0 && index + 1 < argc) {
            profiles = strtoull(argv[++index], NULL, 0);
            explicit_profiles = 1;
        } else if (strcmp(argument, "--scenario") == 0 && index + 1 < argc) {
            if (requested_count < 16) {
                snprintf(requested[requested_count++], sizeof(requested[0]), "%s",
                         argv[++index]);
            } else {
                host_fail("too many --scenario arguments");
            }
        } else {
            fprintf(stderr, "unknown or incomplete argument: %s\n", argument);
            print_usage();
            return 2;
        }
    }

    if (self_test_only) {
        int failures = evidence_self_test_negatives(stdout);
        if (failures != 0) {
            fprintf(stderr, "FAIL: %d negative evidence checks were accepted\n", failures);
            return 1;
        }
        printf("PASS self-test-negatives\n");
        return 0;
    }

    if (requested_count == 0) {
        snprintf(requested[requested_count++], sizeof(requested[0]), "all");
    }
    if (!explicit_profiles) {
        profiles = PROFILE_DEFAULT;
        if (timeline) {
            profiles |= PROFILE_PRESENT_TIMELINE;
        }
    } else {
        timeline = (profiles & PROFILE_PRESENT_TIMELINE) != 0;
    }
    if ((profiles & (PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE |
                     PROFILE_DRI3_DMABUF)) !=
        (PROFILE_CORE_MODERN | PROFILE_PRESENT_SOFTWARE | PROFILE_DRI3_DMABUF)) {
        host_fail("explicit profiles 0x%llx must include core_modern, present_software and "
                  "dri3_dmabuf",
                  (unsigned long long)profiles);
    }

    host_state host;
    memset(&host, 0, sizeof(host));
    host.output_generation = 1;
    host.timeline = timeline;
    host.profiles = profiles;
    host.run_test_only = run_test_only;
    host.kms.fd = -1;
    if (record_path != NULL) {
        host.record = fopen(record_path, "w");
        if (host.record == NULL) {
            host_fail("open record %s: %s", record_path, strerror(errno));
        }
        if (snprintf(host.record_path, sizeof(host.record_path), "%s", record_path) >=
            (int)sizeof(host.record_path)) {
            host_fail("record path too long");
        }
    }
    host_identity_collect(&host.identity);
    char identity_json[4096];
    host_identity_json(&host.identity, identity_json, sizeof(identity_json));
    host_emit_evidence(host.record, identity_json);
    g_active_host = &host;
    atexit(cleanup_active_output);

    drm_device_info devices[HOST_MAX_DEVICES];
    int device_count = discover_drm_devices(devices, HOST_MAX_DEVICES);
    if (device_count == 0) {
        host_emit(&host,
                  "{\"kind\":\"missing_evidence\",\"reason\":"
                  "\"no DRM device with primary and render node\"}");
        fprintf(stderr, "MISSING_EVIDENCE: no DRM device with primary and render node\n");
        return 2;
    }

    int target_device = -1;
    if (render_argument != NULL) {
        for (int index = 0; index < device_count; index++) {
            if (devices[index].has_render &&
                paths_match(devices[index].render_path, render_argument)) {
                target_device = index;
                break;
            }
        }
        if (target_device < 0) {
            host_emit(&host,
                      "{\"kind\":\"missing_evidence\",\"reason\":"
                      "\"render node does not belong to a discovered DRM device\","
                      "\"render_node\":\"%s\"}",
                      render_argument);
            fprintf(stderr, "MISSING_EVIDENCE: render node %s is not a discovered DRM "
                            "render node\n", render_argument);
            return 2;
        }
    } else if (card_argument != NULL) {
        for (int index = 0; index < device_count; index++) {
            if (devices[index].has_card &&
                paths_match(devices[index].card_path, card_argument)) {
                target_device = index;
                break;
            }
        }
        if (target_device < 0) {
            host_emit(&host,
                      "{\"kind\":\"missing_evidence\",\"reason\":"
                      "\"card node does not belong to a discovered DRM device\","
                      "\"card\":\"%s\"}",
                      card_argument);
            fprintf(stderr, "MISSING_EVIDENCE: card node %s is not a discovered DRM "
                            "primary node\n", card_argument);
            return 2;
        }
    } else {
        char last_reason[256] = "no accessible KMS output";
        for (int index = 0; index < device_count; index++) {
            if (!devices[index].has_card || !devices[index].has_render) {
                continue;
            }
            char error[256];
            if (kms_open_output(&host.kms, devices[index].card_path, host.output_generation,
                                error, sizeof(error)) == 0) {
                target_device = index;
                host.output_open = 1;
                break;
            }
            snprintf(last_reason, sizeof(last_reason), "%s", error);
            kms_close_output(&host.kms);
        }
        if (target_device < 0) {
            host_emit(&host,
                      "{\"kind\":\"missing_evidence\",\"reason\":\"%s\"}",
                      last_reason);
            fprintf(stderr, "MISSING_EVIDENCE: %s\n", last_reason);
            return 2;
        }
    }

    if (render_argument != NULL && card_argument != NULL &&
        !paths_match(devices[target_device].card_path, card_argument)) {
        host_fail("--render-node %s and --card %s belong to different DRM devices",
                  render_argument, card_argument);
    }
    if (host.output_open == 0) {
        const char *card_path = card_argument != NULL ? card_argument
                                                       : devices[target_device].card_path;
        char error[256];
        if (kms_open_output(&host.kms, card_path, host.output_generation, error,
                            sizeof(error)) != 0) {
            host_emit(&host,
                      "{\"kind\":\"missing_evidence\",\"reason\":\"%s\"}", error);
            fprintf(stderr, "MISSING_EVIDENCE: %s\n", error);
            return 2;
        }
        host.output_open = 1;
    }
    const char *render_path =
        render_argument != NULL ? render_argument : devices[target_device].render_path;
    host_emit(&host,
              "{\"kind\":\"output_setup\",\"output_id\":\"%s\","
              "\"output_generation\":%llu,\"card\":\"%s\",\"connector_id\":%u,"
              "\"crtc_id\":%u,\"plane_id\":%u,\"mode_width\":%u,\"mode_height\":%u,"
              "\"modeset\":%s}",
              host.kms.output_id, (unsigned long long)host.output_generation,
              host.kms.card_path, host.kms.connector_id, host.kms.crtc_id,
              host.kms.plane_id, host.kms.mode_width, host.kms.mode_height,
              host.kms.changed_crtc ? "true" : "false");
    host_observe("output: %s %ux%u crtc=%u plane=%u generation=%llu",
                 host.kms.output_id, host.kms.mode_width, host.kms.mode_height,
                 host.kms.crtc_id, host.kms.plane_id,
                 (unsigned long long)host.output_generation);

    char driver_name[64];
    char driver_date[64];
    char driver_desc[256];
    int create_status =
        host_create_instance(&host, render_path, 1, driver_name, sizeof(driver_name),
                             driver_date, sizeof(driver_date), driver_desc,
                             sizeof(driver_desc));
    if (create_status == -2) {
        host_emit(&host,
                  "{\"kind\":\"missing_evidence\",\"reason\":"
                  "\"authorized render node unavailable\",\"render_node\":\"%s\"}",
                  render_path);
        fprintf(stderr, "MISSING_EVIDENCE: render node %s unavailable\n", render_path);
        return 2;
    }

    scenario_summary summaries[16];
    int summary_count = 0;
    uint64_t next_device_generation = 1;
    uint64_t next_output_generation = host.output_generation;
    struct {
        const char *name;
        int run;
    } scenarios[] = {
        {"animation", scenario_requested(requested, requested_count, "animation")},
        {"resize", scenario_requested(requested, requested_count, "resize")},
        {"subwindow", scenario_requested(requested, requested_count, "subwindow")},
        {"expose", scenario_requested(requested, requested_count, "expose")},
        {"argb", scenario_requested(requested, requested_count, "argb")},
        {"fallback", scenario_requested(requested, requested_count, "fallback")},
        {"uncertain-flip", scenario_requested(requested, requested_count, "uncertain-flip")},
        {"cross-gpu", scenario_requested(requested, requested_count, "cross-gpu")},
        {"revocation", scenario_requested(requested, requested_count, "revocation")},
    };
    for (size_t index = 0; index < sizeof(scenarios) / sizeof(scenarios[0]); index++) {
        if (!scenarios[index].run) {
            continue;
        }
        const char *name = scenarios[index].name;
        scenario_result result = SCENARIO_PASS;
        if (strcmp(name, "animation") == 0) {
            scenario_animation(&host);
        } else if (strcmp(name, "resize") == 0) {
            scenario_resize(&host);
        } else if (strcmp(name, "subwindow") == 0) {
            scenario_subwindow(&host);
        } else if (strcmp(name, "expose") == 0) {
            scenario_expose(&host);
        } else if (strcmp(name, "argb") == 0) {
            if (host.depth32_visual_present) {
                scenario_argb(&host);
            } else {
                host_emit(&host,
                          "{\"kind\":\"missing_evidence\",\"scenario\":\"argb\","
                          "\"reason\":\"depth-32 ARGB visual absent\"}");
                result = SCENARIO_MISSING;
            }
        } else if (strcmp(name, "fallback") == 0) {
            scenario_fallback(&host);
        } else if (strcmp(name, "uncertain-flip") == 0) {
            scenario_uncertain_flip(&host);
        } else if (strcmp(name, "cross-gpu") == 0) {
            result = scenario_cross_gpu(&host, devices, device_count, target_device);
        } else if (strcmp(name, "revocation") == 0) {
            result = scenario_revocation(&host, devices, device_count, target_device,
                                         &next_device_generation,
                                         &next_output_generation);
        }
        if (summary_count < 16) {
            snprintf(summaries[summary_count].name,
                     sizeof(summaries[summary_count].name), "%s", name);
            summaries[summary_count].result = result;
            summary_count++;
        }
    }

    if (host.inst != NULL) {
        host_stop_instance(&host, "scanout_stopped");
        if (xsv_destroy(host.inst) != XSV_OK) {
            host_fail("final xsv_destroy failed");
        }
        host.inst = NULL;
        close(host.client->fd);
        close(host.xwm_client->fd);
        host.client = NULL;
        host.xwm_client = NULL;
    }
    if (host.output_open) {
        kms_close_output(&host.kms);
        host.output_open = 0;
    }

    int failures = 0;
    int missing = 0;
    for (int index = 0; index < summary_count; index++) {
        if (summaries[index].result == SCENARIO_FAIL) {
            failures++;
        } else if (summaries[index].result == SCENARIO_MISSING) {
            missing++;
        }
    }
    host_emit(&host,
              "{\"kind\":\"summary\",\"device_generation\":%llu,"
              "\"output_generation\":%llu,\"output_id\":\"%s\","
              "\"authority_records\":%d,\"buffer_authority_records\":%d,"
              "\"frame_authority_records\":%d,\"presented_records\":%d,"
              "\"covered_updates\":%d,\"window_requests\":%d,"
              "\"uncertain_flip_events\":%d,\"blocked_submissions\":%d,"
              "\"test_only_rejected\":%s,\"complete\":%s,\"missing_evidence\":%d}",
              (unsigned long long)host.device_generation,
              (unsigned long long)host.output_generation, host.kms.output_id,
              host.authority_count, host.buffer_authority_count,
              host.frame_authority_count, host.presented_count, host.covered_count,
              host.window_request_count,
              host.uncertain_flip_count, host.blocked_submission_count,
              host.test_only_rejected ? "true" : "false",
              (failures == 0 && missing == 0) ? "true" : "false", missing);
    for (int index = 0; index < summary_count; index++) {
        host_emit(&host,
                  "{\"kind\":\"scenario\",\"name\":\"%s\",\"result\":\"%s\"}",
                  summaries[index].name,
                  scenario_result_name(summaries[index].result));
    }

    if (failures != 0) {
        fprintf(stderr, "FAIL: %d scenario failures\n", failures);
        return 1;
    }
    if (missing != 0) {
        fprintf(stderr, "MISSING_EVIDENCE: %d requested scenario(s) lacked hardware "
                        "evidence\n", missing);
        return 2;
    }
    printf("PASS gpu-host\n");
    return 0;
}
