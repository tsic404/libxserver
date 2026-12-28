/*
 * Minimal KMS bridge for the origin host.
 *
 * The origin host only needs the reusable DRM/KMS presentation authority from
 * the GPU host fixture, without importing that fixture's identity header.
 */
#ifndef ORIGIN_HOST_KMS_H
#define ORIGIN_HOST_KMS_H

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#define ORIGIN_KMS_OUTPUT_ID_BYTES 96

typedef struct origin_kms origin_kms;

typedef struct {
    char output_id[ORIGIN_KMS_OUTPUT_ID_BYTES];
    uint64_t output_generation;
    uint64_t commit_sequence;
    int flip_result;
    int has_vblank;
    uint64_t vblank_sequence;
    int has_time;
    uint64_t monotonic_time_ns;
    int out_fence_supported;
    int out_fence_requested;
    int out_fence_fd_received;
    int out_fence_fd_closed;
    int fd_count_before;
    int fd_count_after;
} origin_kms_outcome;

origin_kms *origin_kms_open(const char *card_path, uint32_t *width,
                            uint32_t *height, char *error, size_t error_capacity);
int origin_kms_present(origin_kms *kms, const uint8_t *pixels, uint32_t width,
                       uint32_t height, uint32_t stride, uint32_t fourcc,
                       origin_kms_outcome *outcome, char *error,
                       size_t error_capacity);
void origin_kms_close(origin_kms *kms);
int origin_kms_self_test_out_fence(FILE *out);

#endif /* ORIGIN_HOST_KMS_H */
