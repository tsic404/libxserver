/*
 * Shared records and constants for the standalone GPU host fixture.
 *
 * The fixture links only the installed libxserver.so, the installed public
 * headers and libdrm.  It never reads the build tree.
 */
#ifndef GPU_HOST_H
#define GPU_HOST_H

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#include "identity.h"

#define GPU_HOST_OUTPUT_ID_BYTES 96

/* One physical output authority record (C-X03-EVIDENCE). */
typedef enum {
    FLIP_SUCCESS = 1,
    FLIP_FAILED = 2,
    FLIP_TEST_ONLY = 3,
    FLIP_MISSING = 4,
    FLIP_VBLANK_ONLY = 5,
    FLIP_LOGICAL_COMPLETE = 6,
    FLIP_RENDER_COMPLETE = 7,
    FLIP_UNKNOWN = 8
} flip_result;

typedef struct {
    int has_authority;
    char output_id[GPU_HOST_OUTPUT_ID_BYTES];
    uint64_t output_generation;
    uint64_t accepted_commit_sequence;
    flip_result flip;
    int has_vblank;
    uint64_t vblank_sequence;
    int has_time;
    uint64_t monotonic_time_ns;
    /* Source key K. */
    int has_source;
    int source_is_frame;
    uint64_t src_instance_generation;
    uint64_t src_object_id;
    uint64_t src_object_generation;
    uint64_t src_frame_sequence;
    int src_has_present_id;
    uint64_t src_present_id;
    /* Snapshot/buffer identity. */
    int has_snapshot;
    uint64_t buf_instance_generation;
    uint64_t buffer_id;
    uint64_t buffer_generation;
    uint64_t token;
    uint64_t render_device_id;
    uint64_t device_generation;
    /* Local K -> (output_id, output_generation, commit_sequence) mapping. */
    int has_mapping;
    char map_output_id[GPU_HOST_OUTPUT_ID_BYTES];
    uint64_t map_output_generation;
    uint64_t map_commit_sequence;
    uint64_t map_src_instance_generation;
    uint64_t map_src_object_id;
    uint64_t map_src_object_generation;
    uint64_t map_src_frame_sequence;
    int map_src_has_present_id;
    uint64_t map_src_present_id;
} presentation_evidence;

void evidence_init(presentation_evidence *record);
void evidence_set_source(presentation_evidence *record, uint64_t instance_generation,
                         uint64_t object_id, uint64_t object_generation,
                         uint64_t frame_sequence, int has_present_id,
                         uint64_t present_id, int is_frame);
void evidence_set_snapshot(presentation_evidence *record, uint64_t instance_generation,
                           uint64_t buffer_id, uint64_t buffer_generation,
                           uint64_t token, uint64_t render_device_id,
                           uint64_t device_generation);
void evidence_set_mapping(presentation_evidence *record, const char *output_id,
                          uint64_t output_generation, uint64_t commit_sequence);
int evidence_presentation_confirmed(const presentation_evidence *record);
int evidence_self_test_negatives(FILE *out);
void evidence_json(const presentation_evidence *record, char *buffer, size_t capacity);
const char *flip_result_name(flip_result result);

/* Human-readable and machine-readable output shared by the fixture. */
void host_emit_evidence(FILE *record, const char *line);
void host_fail(const char *format, ...);

#endif /* GPU_HOST_H */
