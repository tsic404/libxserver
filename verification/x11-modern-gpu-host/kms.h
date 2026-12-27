/*
 * Bare DRM/KMS output authority for the independent GPU host fixture.
 */
#ifndef GPU_HOST_KMS_H
#define GPU_HOST_KMS_H

#include <stddef.h>
#include <stdint.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

#include "gpu-host.h"

typedef struct {
    uint32_t fb_id;
    uint32_t gem_handle;
    uint32_t dumb_handle;
    int is_dumb;
    int owned;
} kms_framebuffer;

typedef struct {
    int fd;
    int master;
    char card_path[256];
    char output_id[GPU_HOST_OUTPUT_ID_BYTES];
    uint32_t connector_id;
    uint32_t crtc_id;
    uint32_t plane_id;
    int have_plane;
    drmModeModeInfo mode;
    uint32_t mode_width;
    uint32_t mode_height;
    uint32_t connector_count;
    uint32_t crtc_index;
    /* KMS property identifiers. */
    uint32_t prop_fb_id;
    uint32_t prop_crtc_id;
    uint32_t prop_src_x;
    uint32_t prop_src_y;
    uint32_t prop_src_w;
    uint32_t prop_src_h;
    uint32_t prop_crtc_x;
    uint32_t prop_crtc_y;
    uint32_t prop_crtc_w;
    uint32_t prop_crtc_h;
    uint32_t crtc_prop_mode_id;
    uint32_t crtc_prop_active;
    uint32_t crtc_prop_out_fence_ptr;
    uint32_t conn_prop_crtc_id;
    uint32_t plane_formats[64];
    uint32_t plane_format_count;
    /* Saved state restored when the host stops scanning out. */
    int saved;
    uint32_t saved_fb_id;
    uint32_t saved_crtc_id;
    uint32_t saved_src_x;
    uint32_t saved_src_y;
    uint32_t saved_src_w;
    uint32_t saved_src_h;
    uint32_t saved_crtc_x;
    uint32_t saved_crtc_y;
    uint32_t saved_crtc_w;
    uint32_t saved_crtc_h;
    uint32_t saved_crtc_mode_id;
    uint32_t saved_crtc_active;
    uint32_t saved_conn_crtc_id;
    int changed_crtc;
    uint64_t modeset_blob_id;
    uint64_t output_generation;
    uint64_t accepted_commit_sequence;
    int scanout_active;
    /* Set after an accepted commit whose flip completion is unresolved.  While
     * set, every new commit on this output is refused until the caller either
     * receives the authoritative flip event or verifies device state and stops
     * scanout. */
    int commit_pending;
    uint64_t pending_commit_sequence;
    /* Fault injection for the uncertain-flip scenario.  Both flags are consumed
     * by the next non-test commit. */
    int fault_drop_flip_event;
    int fault_defer_flip_event;
    int has_deferred_event;
    struct drm_event_vblank deferred_event;
    kms_framebuffer current;
} kms_output;

typedef struct {
    int accepted;
    flip_result result;
    uint64_t commit_sequence;
    int has_vblank;
    uint64_t vblank_sequence;
    int has_time;
    uint64_t monotonic_time_ns;
    /* For FLIP_UNKNOWN this descriptor remains open and owned by the caller. */
    int release_fd;
    int err;
} kms_flip_outcome;

void kms_output_init(kms_output *output);
int kms_open_output(kms_output *output, const char *card_path,
                    uint64_t output_generation, char *error, size_t error_size);
int kms_apply_mode(kms_output *output, char *error, size_t error_size);
int kms_supports_fourcc(const kms_output *output, uint32_t fourcc);
int kms_import_dmabuf(kms_output *output, int dmabuf_fd, uint32_t width,
                      uint32_t height, uint32_t fourcc, uint32_t stride,
                      uint32_t offset, kms_framebuffer *frame, char *error,
                      size_t error_size);
int kms_upload_frame(kms_output *output, const uint8_t *pixels, uint32_t width,
                     uint32_t height, uint32_t stride, uint32_t fourcc,
                     kms_framebuffer *frame, char *error, size_t error_size);
int kms_flip(kms_output *output, const kms_framebuffer *frame, int32_t x, int32_t y,
             uint32_t source_width, uint32_t source_height, int test_only,
             kms_flip_outcome *outcome, char *error, size_t error_size);
int kms_poll_pending_flip(kms_output *output, kms_flip_outcome *outcome,
                          char *error, size_t error_size);
int kms_verify_pending_scanout(kms_output *output, uint32_t fb_id, int *scanning,
                               char *error, size_t error_size);
void kms_clear_pending(kms_output *output);
int kms_wait_sync_file(int fd, int timeout_ms, char *error, size_t error_size);
void kms_framebuffer_release(kms_output *output, kms_framebuffer *frame);
int kms_stop_scanout(kms_output *output, int nonblock, uint64_t *time_ns,
                     int *out_fence_fd, char *error, size_t error_size);
void kms_close_output(kms_output *output);

#endif /* GPU_HOST_KMS_H */
