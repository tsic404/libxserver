/*
 * Bare DRM/KMS output authority.
 *
 * The host owns the physical output generation and every accepted commit.
 * A flip is reported successful only after the kernel accepts the atomic
 * commit and delivers the matching page-flip event with a vblank sequence
 * and monotonic timestamp.  TEST_ONLY commits never become flips.
 */
#include "kms.h"

#include <errno.h>
#include <fcntl.h>
#include <linux/sync_file.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include <drm_fourcc.h>
#include <xf86drm.h>

static uint64_t monotonic_ns(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) {
        return 0;
    }
    return (uint64_t)now.tv_sec * 1000000000ull + (uint64_t)now.tv_nsec;
}

void kms_output_init(kms_output *output)
{
    memset(output, 0, sizeof(*output));
    output->fd = -1;
    output->modeset_blob_id = 0;
}

static void fill_vblank_result(kms_flip_outcome *outcome, uint64_t commit_sequence,
                               const struct drm_event_vblank *vblank)
{
    outcome->accepted = 1;
    outcome->result = FLIP_SUCCESS;
    outcome->commit_sequence = commit_sequence;
    outcome->has_vblank = 1;
    outcome->vblank_sequence = vblank->sequence;
    outcome->has_time = 1;
    outcome->monotonic_time_ns =
        (uint64_t)vblank->tv_sec * 1000000000ull + (uint64_t)vblank->tv_usec * 1000ull;
}

static int find_flip_complete(const uint8_t *buffer, size_t length, uint32_t crtc_id,
                              struct drm_event_vblank *out)
{
    size_t offset = 0;
    while (offset + sizeof(struct drm_event) <= length) {
        const struct drm_event *event = (const struct drm_event *)(buffer + offset);
        if (event->length == 0 || offset + event->length > length) {
            break;
        }
        if (event->type == DRM_EVENT_FLIP_COMPLETE &&
            event->length >= sizeof(struct drm_event_vblank)) {
            const struct drm_event_vblank *vblank =
                (const struct drm_event_vblank *)event;
            if (vblank->crtc_id == crtc_id) {
                *out = *vblank;
                return 1;
            }
        }
        offset += event->length;
    }
    return 0;
}

static void drain_stale_events(kms_output *output)
{
    uint8_t event_buffer[512];
    for (;;) {
        struct pollfd descriptor;
        descriptor.fd = output->fd;
        descriptor.events = POLLIN;
        descriptor.revents = 0;
        int ready = poll(&descriptor, 1, 0);
        if (ready <= 0 || (descriptor.revents & POLLIN) == 0) {
            return;
        }
        if (read(output->fd, event_buffer, sizeof(event_buffer)) <= 0) {
            return;
        }
    }
}

static int find_property(kms_output *output, uint32_t object_id, uint32_t object_type,
                         const char *name, uint32_t *prop_id, uint32_t *value)
{
    drmModeObjectProperties *props =
        drmModeObjectGetProperties(output->fd, object_id, object_type);
    if (props == NULL) {
        return -1;
    }
    int found = 0;
    for (uint32_t index = 0; index < props->count_props; index++) {
        drmModePropertyPtr prop = drmModeGetProperty(output->fd, props->props[index]);
        if (prop == NULL) {
            continue;
        }
        if (strcmp(prop->name, name) == 0) {
            if (prop_id != NULL) {
                *prop_id = prop->prop_id;
            }
            if (value != NULL) {
                *value = (uint32_t)props->prop_values[index];
            }
            found = 1;
            drmModeFreeProperty(prop);
            break;
        }
        drmModeFreeProperty(prop);
    }
    drmModeFreeObjectProperties(props);
    return found ? 0 : -1;
}

static const char *path_basename(const char *path)
{
    const char *slash = strrchr(path, '/');
    return slash != NULL ? slash + 1 : path;
}

static int select_primary_plane(kms_output *output, uint32_t crtc_index)
{
    drmModePlaneRes *planes = drmModeGetPlaneResources(output->fd);
    if (planes == NULL) {
        return -1;
    }
    int selected = -1;
    for (uint32_t index = 0; index < planes->count_planes; index++) {
        drmModePlane *plane = drmModeGetPlane(output->fd, planes->planes[index]);
        if (plane == NULL) {
            continue;
        }
        if ((plane->possible_crtcs & (1u << crtc_index)) == 0) {
            drmModeFreePlane(plane);
            continue;
        }
        uint32_t type_id = 0;
        if (find_property(output, plane->plane_id, DRM_MODE_OBJECT_PLANE, "type", &type_id,
                          NULL) != 0) {
            drmModeFreePlane(plane);
            continue;
        }
        drmModeObjectProperties *props =
            drmModeObjectGetProperties(output->fd, plane->plane_id, DRM_MODE_OBJECT_PLANE);
        drmModePropertyPtr type_prop = drmModeGetProperty(output->fd, type_id);
        int primary = 0;
        if (props != NULL && type_prop != NULL) {
            for (uint32_t prop_index = 0; prop_index < props->count_props; prop_index++) {
                if (props->props[prop_index] != type_id) {
                    continue;
                }
                uint64_t value = props->prop_values[prop_index];
                for (int entry = 0; entry < type_prop->count_enums; entry++) {
                    if (type_prop->enums[entry].value == value &&
                        strcmp(type_prop->enums[entry].name, "Primary") == 0) {
                        primary = 1;
                    }
                }
            }
        }
        if (type_prop != NULL) {
            drmModeFreeProperty(type_prop);
        }
        if (props != NULL) {
            drmModeFreeObjectProperties(props);
        }
        if (primary) {
            output->plane_id = plane->plane_id;
            output->plane_format_count = 0;
            for (uint32_t format_index = 0; format_index < plane->count_formats &&
                                                    output->plane_format_count <
                                                        sizeof(output->plane_formats) /
                                                            sizeof(output->plane_formats[0]);
                 format_index++) {
                output->plane_formats[output->plane_format_count++] =
                    plane->formats[format_index];
            }
            selected = 0;
            drmModeFreePlane(plane);
            break;
        }
        drmModeFreePlane(plane);
    }
    drmModeFreePlaneResources(planes);
    return selected;
}

static int save_output_state(kms_output *output, uint32_t crtc_id, uint32_t connector_id)
{
    if (find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "FB_ID",
                      &output->prop_fb_id, &output->saved_fb_id) != 0 ||
        find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "CRTC_ID",
                      &output->prop_crtc_id, &output->saved_crtc_id) != 0 ||
        find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "SRC_X",
                      &output->prop_src_x, &output->saved_src_x) != 0 ||
        find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "SRC_Y",
                      &output->prop_src_y, &output->saved_src_y) != 0 ||
        find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "SRC_W",
                      &output->prop_src_w, &output->saved_src_w) != 0 ||
        find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "SRC_H",
                      &output->prop_src_h, &output->saved_src_h) != 0 ||
        find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "CRTC_X",
                      &output->prop_crtc_x, &output->saved_crtc_x) != 0 ||
        find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "CRTC_Y",
                      &output->prop_crtc_y, &output->saved_crtc_y) != 0 ||
        find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "CRTC_W",
                      &output->prop_crtc_w, &output->saved_crtc_w) != 0 ||
        find_property(output, output->plane_id, DRM_MODE_OBJECT_PLANE, "CRTC_H",
                      &output->prop_crtc_h, &output->saved_crtc_h) != 0 ||
        find_property(output, crtc_id, DRM_MODE_OBJECT_CRTC, "MODE_ID",
                      &output->crtc_prop_mode_id, &output->saved_crtc_mode_id) != 0 ||
        find_property(output, crtc_id, DRM_MODE_OBJECT_CRTC, "ACTIVE",
                      &output->crtc_prop_active, &output->saved_crtc_active) != 0 ||
        find_property(output, connector_id, DRM_MODE_OBJECT_CONNECTOR, "CRTC_ID",
                      &output->conn_prop_crtc_id, &output->saved_conn_crtc_id) != 0) {
        return -1;
    }
    if (find_property(output, crtc_id, DRM_MODE_OBJECT_CRTC, "OUT_FENCE_PTR",
                      &output->crtc_prop_out_fence_ptr, NULL) != 0) {
        output->crtc_prop_out_fence_ptr = 0;
    }
    output->saved = 1;
    return 0;
}

int kms_open_output(kms_output *output, const char *card_path, uint64_t output_generation,
                    char *error, size_t error_size)
{
    if (output == NULL || card_path == NULL) {
        return -1;
    }
    kms_output_init(output);
    output->output_generation = output_generation;
    if (snprintf(output->card_path, sizeof(output->card_path), "%s", card_path) >=
        (int)sizeof(output->card_path)) {
        snprintf(error, error_size, "card path too long");
        return -1;
    }
    output->fd = open(card_path, O_RDWR | O_CLOEXEC);
    if (output->fd < 0) {
        snprintf(error, error_size, "open %s: %s", card_path, strerror(errno));
        return -1;
    }
    if (drmSetClientCap(output->fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1) != 0 ||
        drmSetClientCap(output->fd, DRM_CLIENT_CAP_ATOMIC, 1) != 0) {
        snprintf(error, error_size, "CONFIG_DRM atomic/universal planes unsupported");
        return -1;
    }
    if (drmSetMaster(output->fd) != 0) {
        snprintf(error, error_size, "drmSetMaster on %s: %s", card_path, strerror(errno));
        return -1;
    }
    output->master = 1;

    drmModeRes *resources = drmModeGetResources(output->fd);
    if (resources == NULL) {
        snprintf(error, error_size, "drmModeGetResources: %s", strerror(errno));
        return -1;
    }
    drmModeConnector *connector = NULL;
    for (int index = 0; index < resources->count_connectors; index++) {
        drmModeConnector *candidate =
            drmModeGetConnector(output->fd, resources->connectors[index]);
        if (candidate == NULL) {
            continue;
        }
        if (candidate->connection != DRM_MODE_CONNECTED || candidate->count_modes == 0) {
            drmModeFreeConnector(candidate);
            continue;
        }
        if (connector == NULL || candidate->encoder_id != 0) {
            if (connector != NULL) {
                drmModeFreeConnector(connector);
            }
            connector = candidate;
            if (connector->encoder_id != 0) {
                break;
            }
        } else {
            drmModeFreeConnector(candidate);
        }
    }
    if (connector == NULL) {
        snprintf(error, error_size, "%s has no connected connector with a mode", card_path);
        drmModeFreeResources(resources);
        return -1;
    }
    output->connector_id = connector->connector_id;
    output->connector_count = (uint32_t)resources->count_connectors;

    uint32_t crtc_id = 0;
    if (connector->encoder_id != 0) {
        drmModeEncoder *encoder = drmModeGetEncoder(output->fd, connector->encoder_id);
        if (encoder != NULL) {
            crtc_id = encoder->crtc_id;
            drmModeFreeEncoder(encoder);
        }
    }
    uint32_t crtc_index = 0;
    int crtc_found = 0;
    for (int index = 0; index < resources->count_crtcs; index++) {
        if (crtc_id != 0 && resources->crtcs[index] == crtc_id) {
            crtc_index = (uint32_t)index;
            crtc_found = 1;
            break;
        }
    }
    if (!crtc_found) {
        if (resources->count_crtcs == 0) {
            snprintf(error, error_size, "%s has no CRTC", card_path);
            drmModeFreeConnector(connector);
            drmModeFreeResources(resources);
            return -1;
        }
        crtc_id = resources->crtcs[0];
        crtc_index = 0;
    }
    output->crtc_id = crtc_id;
    output->crtc_index = crtc_index;

    drmModeCrtc *crtc = drmModeGetCrtc(output->fd, crtc_id);
    int crtc_active = crtc != NULL && crtc->mode_valid && crtc->buffer_id != 0;
    if (crtc_active) {
        output->mode = crtc->mode;
    } else {
        output->mode = connector->modes[0];
    }
    output->mode_width = output->mode.hdisplay;
    output->mode_height = output->mode.vdisplay;
    if (crtc != NULL) {
        drmModeFreeCrtc(crtc);
    }

    if (select_primary_plane(output, crtc_index) != 0) {
        snprintf(error, error_size, "%s has no usable primary plane for CRTC %u", card_path,
                 crtc_id);
        drmModeFreeConnector(connector);
        drmModeFreeResources(resources);
        return -1;
    }
    output->have_plane = 1;
    if (save_output_state(output, crtc_id, output->connector_id) != 0) {
        snprintf(error, error_size, "required KMS plane/CRTC/connector properties missing");
        drmModeFreeConnector(connector);
        drmModeFreeResources(resources);
        return -1;
    }

    const char *type_name = drmModeGetConnectorTypeName(connector->connector_type);
    if (type_name == NULL) {
        type_name = "CONNECTOR";
    }
    snprintf(output->output_id, sizeof(output->output_id), "%s-%s-%u",
             path_basename(card_path), type_name, connector->connector_type_id);
    output->current.fb_id = output->saved_fb_id;
    output->current.owned = 0;
    output->scanout_active = crtc_active;

    drmModeFreeConnector(connector);
    drmModeFreeResources(resources);

    if (!crtc_active) {
        return kms_apply_mode(output, error, error_size);
    }
    return 0;
}

int kms_apply_mode(kms_output *output, char *error, size_t error_size)
{
    struct drm_mode_create_dumb dumb;
    memset(&dumb, 0, sizeof(dumb));
    dumb.width = output->mode_width;
    dumb.height = output->mode_height;
    dumb.bpp = 32;
    if (drmIoctl(output->fd, DRM_IOCTL_MODE_CREATE_DUMB, &dumb) != 0) {
        snprintf(error, error_size, "create black modeset BO: %s", strerror(errno));
        return -1;
    }
    uint32_t handle = dumb.handle;
    uint32_t pitch = dumb.pitch;
    uint32_t offsets[4] = {0, 0, 0, 0};
    uint32_t handles[4] = {handle, 0, 0, 0};
    uint32_t pitches[4] = {pitch, 0, 0, 0};
    uint32_t fb_id = 0;
    if (drmModeAddFB2(output->fd, output->mode_width, output->mode_height,
                      DRM_FORMAT_XRGB8888, handles, pitches, offsets, &fb_id, 0) != 0) {
        snprintf(error, error_size, "create black modeset FB: %s", strerror(errno));
        drmModeDestroyDumbBuffer(output->fd, handle);
        return -1;
    }
    drmModeCreatePropertyBlob(output->fd, &output->mode, sizeof(output->mode),
                              (uint32_t *)&output->modeset_blob_id);

    drmModeAtomicReq *request = drmModeAtomicAlloc();
    drmModeAtomicAddProperty(request, output->crtc_id, output->crtc_prop_mode_id,
                             output->modeset_blob_id);
    drmModeAtomicAddProperty(request, output->crtc_id, output->crtc_prop_active, 1);
    drmModeAtomicAddProperty(request, output->connector_id, output->conn_prop_crtc_id,
                             output->crtc_id);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_id,
                             output->crtc_id);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_fb_id, fb_id);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_x, 0);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_y, 0);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_w,
                             (uint64_t)output->mode_width << 16);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_h,
                             (uint64_t)output->mode_height << 16);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_x, 0);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_y, 0);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_w,
                             output->mode_width);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_h,
                             output->mode_height);
    int rc = drmModeAtomicCommit(output->fd, request, DRM_MODE_ATOMIC_ALLOW_MODESET, NULL);
    int saved_errno = errno;
    drmModeAtomicFree(request);
    if (rc != 0) {
        snprintf(error, error_size, "initial modeset commit: %s", strerror(saved_errno));
        drmModeRmFB(output->fd, fb_id);
        drmModeDestroyDumbBuffer(output->fd, handle);
        return -1;
    }
    output->changed_crtc = 1;
    output->scanout_active = 1;
    output->current.fb_id = fb_id;
    output->current.dumb_handle = handle;
    output->current.is_dumb = 1;
    output->current.owned = 1;
    return 0;
}

int kms_supports_fourcc(const kms_output *output, uint32_t fourcc)
{
    for (uint32_t index = 0; index < output->plane_format_count; index++) {
        if (output->plane_formats[index] == fourcc) {
            return 1;
        }
    }
    return 0;
}

int kms_import_dmabuf(kms_output *output, int dmabuf_fd, uint32_t width, uint32_t height,
                      uint32_t fourcc, uint32_t stride, uint32_t offset, kms_framebuffer *frame,
                      char *error, size_t error_size)
{
    memset(frame, 0, sizeof(*frame));
    if (!kms_supports_fourcc(output, fourcc)) {
        snprintf(error, error_size, "primary plane does not support fourcc 0x%x", fourcc);
        return -1;
    }
    uint32_t handle = 0;
    if (drmPrimeFDToHandle(output->fd, dmabuf_fd, &handle) != 0) {
        snprintf(error, error_size, "drmPrimeFDToHandle: %s", strerror(errno));
        return -1;
    }
    uint32_t handles[4] = {handle, 0, 0, 0};
    uint32_t pitches[4] = {stride, 0, 0, 0};
    uint32_t offsets[4] = {offset, 0, 0, 0};
    uint32_t fb_id = 0;
    if (drmModeAddFB2(output->fd, width, height, fourcc, handles, pitches, offsets, &fb_id,
                      0) != 0) {
        snprintf(error, error_size, "drmModeAddFB2: %s", strerror(errno));
        drmCloseBufferHandle(output->fd, handle);
        return -1;
    }
    frame->fb_id = fb_id;
    frame->gem_handle = handle;
    frame->owned = 1;
    return 0;
}

int kms_upload_frame(kms_output *output, const uint8_t *pixels, uint32_t width,
                     uint32_t height, uint32_t stride, uint32_t fourcc,
                     kms_framebuffer *frame, char *error, size_t error_size)
{
    memset(frame, 0, sizeof(*frame));
    if (!kms_supports_fourcc(output, fourcc)) {
        snprintf(error, error_size, "primary plane does not support fourcc 0x%x", fourcc);
        return -1;
    }
    struct drm_mode_create_dumb dumb;
    memset(&dumb, 0, sizeof(dumb));
    dumb.width = width;
    dumb.height = height;
    dumb.bpp = 32;
    if (drmIoctl(output->fd, DRM_IOCTL_MODE_CREATE_DUMB, &dumb) != 0) {
        snprintf(error, error_size, "create frame BO: %s", strerror(errno));
        return -1;
    }
    struct drm_mode_map_dumb map;
    memset(&map, 0, sizeof(map));
    map.handle = dumb.handle;
    if (drmIoctl(output->fd, DRM_IOCTL_MODE_MAP_DUMB, &map) != 0) {
        snprintf(error, error_size, "map frame BO: %s", strerror(errno));
        drmModeDestroyDumbBuffer(output->fd, dumb.handle);
        return -1;
    }
    uint8_t *mapped = mmap(NULL, dumb.size, PROT_READ | PROT_WRITE, MAP_SHARED, output->fd,
                           (off_t)map.offset);
    if (mapped == MAP_FAILED) {
        snprintf(error, error_size, "mmap frame BO: %s", strerror(errno));
        drmModeDestroyDumbBuffer(output->fd, dumb.handle);
        return -1;
    }
    size_t row = (size_t)width * 4;
    if (row > dumb.pitch) {
        row = dumb.pitch;
    }
    for (uint32_t y = 0; y < height; y++) {
        memcpy(mapped + (size_t)y * dumb.pitch, pixels + (size_t)y * stride, row);
    }
    munmap(mapped, dumb.size);
    uint32_t handles[4] = {dumb.handle, 0, 0, 0};
    uint32_t pitches[4] = {dumb.pitch, 0, 0, 0};
    uint32_t offsets[4] = {0, 0, 0, 0};
    uint32_t fb_id = 0;
    if (drmModeAddFB2(output->fd, width, height, fourcc, handles, pitches, offsets, &fb_id,
                      0) != 0) {
        snprintf(error, error_size, "drmModeAddFB2(frame): %s", strerror(errno));
        drmModeDestroyDumbBuffer(output->fd, dumb.handle);
        return -1;
    }
    frame->fb_id = fb_id;
    frame->dumb_handle = dumb.handle;
    frame->is_dumb = 1;
    frame->owned = 1;
    return 0;
}

int kms_flip(kms_output *output, const kms_framebuffer *frame, int32_t x, int32_t y,
             uint32_t source_width, uint32_t source_height, int test_only,
             kms_flip_outcome *outcome, char *error, size_t error_size)
{
    memset(outcome, 0, sizeof(*outcome));
    outcome->result = FLIP_FAILED;
    outcome->release_fd = -1;
    if (!output->have_plane || frame == NULL || source_width == 0 || source_height == 0) {
        snprintf(error, error_size, "invalid flip arguments");
        return -1;
    }
    if (output->commit_pending) {
        outcome->accepted = 0;
        outcome->result = FLIP_FAILED;
        outcome->err = EBUSY;
        snprintf(error, error_size,
                 "output frozen: commit %llu presentation unresolved",
                 (unsigned long long)output->pending_commit_sequence);
        return -1;
    }
    if (x < 0) {
        x = 0;
    }
    if (y < 0) {
        y = 0;
    }
    uint32_t crtc_width = source_width;
    uint32_t crtc_height = source_height;
    if ((uint32_t)x >= output->mode_width || (uint32_t)y >= output->mode_height) {
        snprintf(error, error_size, "surface origin %d,%d lies outside %ux%u output", x, y,
                 output->mode_width, output->mode_height);
        return -1;
    }
    if ((uint32_t)x + crtc_width > output->mode_width) {
        crtc_width = output->mode_width - (uint32_t)x;
    }
    if ((uint32_t)y + crtc_height > output->mode_height) {
        crtc_height = output->mode_height - (uint32_t)y;
    }

    drmModeAtomicReq *request = drmModeAtomicAlloc();
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_id,
                             output->crtc_id);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_fb_id, frame->fb_id);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_x, 0);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_y, 0);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_w,
                             (uint64_t)source_width << 16);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_h,
                             (uint64_t)source_height << 16);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_x, (uint32_t)x);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_y, (uint32_t)y);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_w, crtc_width);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_h, crtc_height);
    uint64_t out_fence_ptr = 0;
    int want_out_fence = !test_only && output->crtc_prop_out_fence_ptr != 0;
    if (want_out_fence) {
        drmModeAtomicAddProperty(request, output->crtc_id,
                                 output->crtc_prop_out_fence_ptr,
                                 (uint64_t)(uintptr_t)&out_fence_ptr);
    }

    if (test_only) {
        int rc = drmModeAtomicCommit(output->fd, request, DRM_MODE_ATOMIC_TEST_ONLY, NULL);
        int saved_errno = errno;
        drmModeAtomicFree(request);
        outcome->accepted = rc == 0;
        outcome->result = FLIP_TEST_ONLY;
        outcome->err = rc == 0 ? 0 : saved_errno;
        if (rc != 0) {
            snprintf(error, error_size, "TEST_ONLY commit: %s", strerror(saved_errno));
            return -1;
        }
        return 0;
    }

    int drop_event = output->fault_drop_flip_event;
    int defer_event = output->fault_defer_flip_event;
    output->fault_drop_flip_event = 0;
    output->fault_defer_flip_event = 0;
    drain_stale_events(output);

    int rc = drmModeAtomicCommit(output->fd, request,
                                 DRM_MODE_ATOMIC_NONBLOCK | DRM_MODE_PAGE_FLIP_EVENT, NULL);
    int saved_errno = errno;
    drmModeAtomicFree(request);
    if (rc != 0) {
        outcome->accepted = 0;
        outcome->result = FLIP_FAILED;
        outcome->err = saved_errno;
        snprintf(error, error_size, "atomic flip commit: %s", strerror(saved_errno));
        return -1;
    }
    outcome->accepted = 1;
    output->accepted_commit_sequence++;
    outcome->commit_sequence = output->accepted_commit_sequence;
    if (want_out_fence && out_fence_ptr != 0) {
        outcome->release_fd = (int)out_fence_ptr;
    }

    uint8_t event_buffer[512];
    uint64_t deadline = monotonic_ns() + 2000000000ull;
    while (monotonic_ns() < deadline) {
        struct pollfd descriptor;
        descriptor.fd = output->fd;
        descriptor.events = POLLIN;
        descriptor.revents = 0;
        int timeout = (int)((deadline - monotonic_ns()) / 1000000ull);
        if (timeout < 0) {
            timeout = 0;
        }
        if (timeout > 50) {
            timeout = 50;
        }
        int ready = poll(&descriptor, 1, timeout);
        if (ready <= 0) {
            continue;
        }
        ssize_t got = read(output->fd, event_buffer, sizeof(event_buffer));
        if (got <= 0) {
            continue;
        }
        size_t offset = 0;
        while (offset + sizeof(struct drm_event) <= (size_t)got) {
            const struct drm_event *event =
                (const struct drm_event *)(event_buffer + offset);
            if (event->length == 0 || offset + event->length > (size_t)got) {
                break;
            }
            if (event->type == DRM_EVENT_FLIP_COMPLETE &&
                event->length >= sizeof(struct drm_event_vblank)) {
                const struct drm_event_vblank *vblank =
                    (const struct drm_event_vblank *)event;
                if (vblank->crtc_id == output->crtc_id) {
                    if (defer_event) {
                        output->deferred_event = *vblank;
                        output->has_deferred_event = 1;
                    } else if (!drop_event) {
                        fill_vblank_result(outcome, outcome->commit_sequence, vblank);
                        output->scanout_active = 1;
                        return 0;
                    }
                }
            }
            offset += event->length;
        }
    }
    /* The commit was accepted, but missing its completion event leaves the
     * presentation result unknown.  Keep the out-fence open and freeze this
     * output so the caller can hold the framebuffer and reader lease until the
     * event arrives or device state shows scanout has stopped. */
    outcome->result = FLIP_UNKNOWN;
    outcome->has_vblank = 0;
    outcome->has_time = 0;
    outcome->err = ETIMEDOUT;
    output->commit_pending = 1;
    output->pending_commit_sequence = outcome->commit_sequence;
    snprintf(error, error_size,
             "page flip event not received for commit %llu; presentation unknown",
             (unsigned long long)outcome->commit_sequence);
    return 0;
}

int kms_poll_pending_flip(kms_output *output, kms_flip_outcome *outcome,
                          char *error, size_t error_size)
{
    memset(outcome, 0, sizeof(*outcome));
    outcome->result = FLIP_UNKNOWN;
    outcome->release_fd = -1;
    if (!output->commit_pending) {
        return 0;
    }
    if (output->has_deferred_event) {
        struct drm_event_vblank vblank = output->deferred_event;
        fill_vblank_result(outcome, output->pending_commit_sequence, &vblank);
        output->scanout_active = 1;
        kms_clear_pending(output);
        return 1;
    }
    uint8_t event_buffer[512];
    for (;;) {
        struct pollfd descriptor;
        descriptor.fd = output->fd;
        descriptor.events = POLLIN;
        descriptor.revents = 0;
        int ready = poll(&descriptor, 1, 0);
        if (ready < 0) {
            if (errno == EINTR) {
                continue;
            }
            snprintf(error, error_size, "poll pending flip event: %s",
                     strerror(errno));
            return -1;
        }
        if (ready == 0 || (descriptor.revents & POLLIN) == 0) {
            return 0;
        }
        ssize_t got = read(output->fd, event_buffer, sizeof(event_buffer));
        if (got <= 0) {
            return 0;
        }
        struct drm_event_vblank vblank;
        if (find_flip_complete(event_buffer, (size_t)got, output->crtc_id, &vblank)) {
            fill_vblank_result(outcome, output->pending_commit_sequence, &vblank);
            output->scanout_active = 1;
            kms_clear_pending(output);
            return 1;
        }
    }
}

int kms_verify_pending_scanout(kms_output *output, uint32_t fb_id, int *scanning,
                               char *error, size_t error_size)
{
    if (scanning != NULL) {
        *scanning = 0;
    }
    drmModePlane *plane = drmModeGetPlane(output->fd, output->plane_id);
    if (plane == NULL) {
        snprintf(error, error_size, "drmModeGetPlane(%u): %s", output->plane_id,
                 strerror(errno));
        return -1;
    }
    if (scanning != NULL) {
        *scanning = plane->crtc_id == output->crtc_id && plane->fb_id == fb_id;
    }
    drmModeFreePlane(plane);
    return 0;
}

void kms_clear_pending(kms_output *output)
{
    output->commit_pending = 0;
    output->pending_commit_sequence = 0;
    output->has_deferred_event = 0;
    memset(&output->deferred_event, 0, sizeof(output->deferred_event));
}

int kms_wait_sync_file(int fd, int timeout_ms, char *error, size_t error_size)
{
    if (fd < 0) {
        snprintf(error, error_size, "missing sync_file descriptor");
        return -1;
    }
    uint64_t deadline = monotonic_ns() + (uint64_t)timeout_ms * 1000000ull;
    for (;;) {
        struct pollfd descriptor;
        descriptor.fd = fd;
        descriptor.events = POLLIN;
        descriptor.revents = 0;
        uint64_t remaining = deadline > monotonic_ns() ? deadline - monotonic_ns() : 0;
        int timeout = (int)(remaining / 1000000ull);
        if (timeout > 50) {
            timeout = 50;
        }
        int ready = poll(&descriptor, 1, timeout);
        if (ready > 0 && (descriptor.revents & POLLNVAL) != 0) {
            snprintf(error, error_size, "acquire sync_file descriptor invalid");
            return -1;
        }
        struct sync_file_info info;
        memset(&info, 0, sizeof(info));
        if (ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0) {
            if (info.status > 0) {
                return 0;
            }
            if (info.status < 0) {
                snprintf(error, error_size, "acquire sync_file errored (%d)", info.status);
                return -1;
            }
        } else if (errno != ENOTTY && errno != EINVAL) {
            snprintf(error, error_size, "acquire sync_file query: %s", strerror(errno));
            return -1;
        }
        if (monotonic_ns() >= deadline) {
            snprintf(error, error_size, "acquire sync_file not ready within %d ms",
                     timeout_ms);
            return -1;
        }
    }
}

void kms_framebuffer_release(kms_output *output, kms_framebuffer *frame)
{
    if (frame == NULL || !frame->owned) {
        return;
    }
    if (frame->fb_id != 0) {
        drmModeRmFB(output->fd, frame->fb_id);
    }
    if (frame->is_dumb) {
        if (frame->dumb_handle != 0) {
            drmModeDestroyDumbBuffer(output->fd, frame->dumb_handle);
        }
    } else if (frame->gem_handle != 0) {
        drmCloseBufferHandle(output->fd, frame->gem_handle);
    }
    memset(frame, 0, sizeof(*frame));
}

int kms_stop_scanout(kms_output *output, int nonblock, uint64_t *time_ns,
                     int *out_fence_fd, char *error, size_t error_size)
{
    if (out_fence_fd != NULL) {
        *out_fence_fd = -1;
    }
    if (!output->saved) {
        return 0;
    }
    drmModeAtomicReq *request = drmModeAtomicAlloc();
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_id,
                             output->saved_crtc_id);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_fb_id,
                             output->saved_fb_id);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_x,
                             output->saved_src_x);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_y,
                             output->saved_src_y);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_w,
                             output->saved_src_w);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_src_h,
                             output->saved_src_h);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_x,
                             output->saved_crtc_x);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_y,
                             output->saved_crtc_y);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_w,
                             output->saved_crtc_w);
    drmModeAtomicAddProperty(request, output->plane_id, output->prop_crtc_h,
                             output->saved_crtc_h);
    if (output->changed_crtc) {
        drmModeAtomicAddProperty(request, output->crtc_id, output->crtc_prop_mode_id, 0);
        drmModeAtomicAddProperty(request, output->crtc_id, output->crtc_prop_active, 0);
        drmModeAtomicAddProperty(request, output->connector_id, output->conn_prop_crtc_id,
                                 0);
    }
    uint64_t out_fence_ptr = 0;
    int want_out_fence = output->crtc_prop_out_fence_ptr != 0;
    if (want_out_fence) {
        drmModeAtomicAddProperty(request, output->crtc_id,
                                 output->crtc_prop_out_fence_ptr,
                                 (uint64_t)(uintptr_t)&out_fence_ptr);
    }
    uint32_t flags = output->changed_crtc ? DRM_MODE_ATOMIC_ALLOW_MODESET : 0;
    if (nonblock) {
        flags |= DRM_MODE_ATOMIC_NONBLOCK;
    }
    int rc = drmModeAtomicCommit(output->fd, request, flags, NULL);
    if (rc != 0 && nonblock && output->changed_crtc) {
        out_fence_ptr = 0;
        rc = drmModeAtomicCommit(output->fd, request,
                                 flags & ~(uint32_t)DRM_MODE_ATOMIC_NONBLOCK, NULL);
    }
    int saved_errno = errno;
    drmModeAtomicFree(request);
    if (rc != 0) {
        snprintf(error, error_size, "restore scanout state: %s", strerror(saved_errno));
        return -1;
    }
    if (want_out_fence && out_fence_ptr != 0 && out_fence_fd != NULL) {
        *out_fence_fd = (int)out_fence_ptr;
    }
    output->scanout_active = 0;
    if (time_ns != NULL) {
        *time_ns = monotonic_ns();
    }
    return 0;
}

void kms_close_output(kms_output *output)
{
    if (output == NULL) {
        return;
    }
    if (output->fd >= 0) {
        kms_framebuffer_release(output, &output->current);
        if (output->modeset_blob_id != 0) {
            drmModeDestroyPropertyBlob(output->fd, (uint32_t)output->modeset_blob_id);
            output->modeset_blob_id = 0;
        }
        if (output->master) {
            drmDropMaster(output->fd);
            output->master = 0;
        }
        close(output->fd);
        output->fd = -1;
    }
}
