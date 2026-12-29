#include "origin-kms.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "kms.h"

struct origin_kms {
    kms_output output;
    kms_framebuffer frame;
    int frame_owned;
};

static int count_open_fds(void)
{
    DIR *directory = opendir("/proc/self/fd");
    if (directory == NULL) {
        return -1;
    }
    int count = 0;
    struct dirent *entry;
    while ((entry = readdir(directory)) != NULL) {
        if (entry->d_name[0] == '.') {
            continue;
        }
        int numeric = 1;
        for (const char *cursor = entry->d_name; *cursor != '\0'; cursor++) {
            if (*cursor < '0' || *cursor > '9') {
                numeric = 0;
                break;
            }
        }
        if (numeric) {
            count++;
        }
    }
    closedir(directory);
    return count - 1;
}

static int release_flip_fence(kms_flip_outcome *flip)
{
    if (flip == NULL || flip->release_fd < 0) {
        return 0;
    }
    int fd = flip->release_fd;
    flip->release_fd = -1;
    return close(fd) == 0 ? 1 : -1;
}

origin_kms *origin_kms_open(const char *card_path, uint32_t *width,
                            uint32_t *height, char *error, size_t error_capacity)
{
    origin_kms *kms = calloc(1, sizeof(*kms));
    if (kms == NULL) {
        snprintf(error, error_capacity, "allocate KMS bridge: %s", strerror(errno));
        return NULL;
    }
    kms_output_init(&kms->output);
    int opened = kms_open_output(&kms->output, card_path, 1, error, error_capacity);
    if (opened != 0) {
        free(kms);
        return NULL;
    }
    if (width != NULL) {
        *width = kms->output.mode_width;
    }
    if (height != NULL) {
        *height = kms->output.mode_height;
    }
    return kms;
}

int origin_kms_present(origin_kms *kms, const uint8_t *pixels, uint32_t width,
                       uint32_t height, uint32_t stride, uint32_t fourcc,
                       origin_kms_outcome *outcome, char *error,
                       size_t error_capacity)
{
    if (kms == NULL || outcome == NULL) {
        snprintf(error, error_capacity, "present call is missing its output state");
        return -1;
    }
    memset(outcome, 0, sizeof(*outcome));
    outcome->out_fence_supported = kms->output.crtc_prop_out_fence_ptr != 0;
    outcome->out_fence_requested = outcome->out_fence_supported;
    if (!kms_supports_fourcc(&kms->output, fourcc)) {
        snprintf(error, error_capacity, "KMS output does not support fourcc %u",
                 fourcc);
        return -1;
    }
    kms_framebuffer next;
    memset(&next, 0, sizeof(next));
    int uploaded = kms_upload_frame(&kms->output, pixels, width, height, stride,
                                    fourcc, &next, error, error_capacity);
    if (uploaded != 0) {
        return -1;
    }
    kms_flip_outcome flip;
    memset(&flip, 0, sizeof(flip));
    int fd_count_before = count_open_fds();
    int flipped = kms_flip(&kms->output, &next, 0, 0, width, height, 0,
                           &flip, error, error_capacity);
    int received = flip.release_fd;
    int released = release_flip_fence(&flip);
    int fd_count_after = count_open_fds();
    outcome->fd_count_before = fd_count_before;
    outcome->fd_count_after = fd_count_after;
    outcome->out_fence_fd_received = received >= 0;
    outcome->out_fence_fd_closed = received >= 0 && released == 1;
    if (received >= 0 && released != 1) {
        kms_framebuffer_release(&kms->output, &next);
        snprintf(error, error_capacity,
                 "failed to close out-fence fd %d: %s", received,
                 strerror(errno));
        return -1;
    }
    if (flipped != 0) {
        kms_framebuffer_release(&kms->output, &next);
        return -1;
    }
    if (flip.result != FLIP_SUCCESS || !flip.accepted || flip.commit_sequence == 0 ||
        !flip.has_vblank || flip.vblank_sequence == 0 || !flip.has_time ||
        flip.monotonic_time_ns == 0) {
        kms_framebuffer_release(&kms->output, &next);
        snprintf(error, error_capacity,
                 "KMS flip did not return complete physical presentation "
                 "authority (result=%d accepted=%d vblank=%llu time=%llu)",
                 (int)flip.result, flip.accepted,
                 (unsigned long long)flip.vblank_sequence,
                 (unsigned long long)flip.monotonic_time_ns);
        return -1;
    }
    if (kms->frame_owned) {
        kms_framebuffer_release(&kms->output, &kms->frame);
    }
    kms->frame = next;
    kms->frame_owned = 1;
    snprintf(outcome->output_id, sizeof(outcome->output_id), "%s",
             kms->output.output_id);
    outcome->output_generation = kms->output.output_generation;
    outcome->commit_sequence = flip.commit_sequence;
    outcome->flip_result = (int)flip.result;
    outcome->has_vblank = 1;
    outcome->vblank_sequence = flip.vblank_sequence;
    outcome->has_time = 1;
    outcome->monotonic_time_ns = flip.monotonic_time_ns;
    return 0;
}

int origin_kms_self_test_out_fence(FILE *out)
{
    int failures = 0;
    int baseline = count_open_fds();
    int frames = 64;
    int closed = 0;
    for (int index = 0; index < frames; index++) {
        int fence_fd = open("/dev/null", O_RDONLY | O_CLOEXEC);
        if (fence_fd < 0) {
            failures++;
            continue;
        }
        kms_flip_outcome flip;
        memset(&flip, 0, sizeof(flip));
        flip.release_fd = fence_fd;
        flip.result = index % 2 == 0 ? FLIP_SUCCESS : FLIP_FAILED;
        flip.accepted = index % 2 == 0;
        int released = release_flip_fence(&flip);
        errno = 0;
        int still_open = fcntl(fence_fd, F_GETFD) != -1 || errno != EBADF;
        if (released != 1 || flip.release_fd != -1 || still_open) {
            failures++;
        } else {
            closed++;
        }
        if (release_flip_fence(&flip) != 0) {
            failures++;
        }
    }
    int after = count_open_fds();
    if (after != baseline) {
        failures++;
    }
    fprintf(out,
            "%s out_fence_fd_ownership: frames=%d fd_before=%d fd_after=%d "
            "closed=%d\n",
            failures == 0 ? "NEGATIVE" : "FAIL", frames, baseline, after, closed);
    return failures;
}

void origin_kms_close(origin_kms *kms)
{
    if (kms == NULL) {
        return;
    }
    if (kms->frame_owned) {
        kms_framebuffer_release(&kms->output, &kms->frame);
        kms->frame_owned = 0;
    }
    kms_close_output(&kms->output);
    free(kms);
}
