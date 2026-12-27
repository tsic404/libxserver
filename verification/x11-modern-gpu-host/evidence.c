/*
 * Output authority evidence and its negative checks (C-X03-EVIDENCE).
 *
 * Logical protocol completion, acquire readiness and renderer completion are
 * recorded separately and never confirm physical presentation.  A source
 * frame is presented only when its local K -> (output_id, output_generation,
 * commit_sequence) mapping matches an output authority record whose flip is a
 * real accepted atomic commit followed by a matching page-flip/vblank event.
 */
#include "gpu-host.h"

#include <stdio.h>
#include <string.h>

void evidence_init(presentation_evidence *record)
{
    memset(record, 0, sizeof(*record));
}

void evidence_set_source(presentation_evidence *record, uint64_t instance_generation,
                         uint64_t object_id, uint64_t object_generation,
                         uint64_t frame_sequence, int has_present_id,
                         uint64_t present_id, int is_frame)
{
    record->has_source = 1;
    record->source_is_frame = is_frame;
    record->src_instance_generation = instance_generation;
    record->src_object_id = object_id;
    record->src_object_generation = object_generation;
    record->src_frame_sequence = frame_sequence;
    record->src_has_present_id = has_present_id;
    record->src_present_id = present_id;
    record->map_src_instance_generation = instance_generation;
    record->map_src_object_id = object_id;
    record->map_src_object_generation = object_generation;
    record->map_src_frame_sequence = frame_sequence;
    record->map_src_has_present_id = has_present_id;
    record->map_src_present_id = present_id;
}

void evidence_set_snapshot(presentation_evidence *record, uint64_t instance_generation,
                           uint64_t buffer_id, uint64_t buffer_generation, uint64_t token,
                           uint64_t render_device_id, uint64_t device_generation)
{
    record->has_snapshot = 1;
    record->buf_instance_generation = instance_generation;
    record->buffer_id = buffer_id;
    record->buffer_generation = buffer_generation;
    record->token = token;
    record->render_device_id = render_device_id;
    record->device_generation = device_generation;
}

void evidence_set_mapping(presentation_evidence *record, const char *output_id,
                          uint64_t output_generation, uint64_t commit_sequence)
{
    record->has_mapping = 1;
    record->map_output_id[0] = '\0';
    if (output_id != NULL) {
        snprintf(record->map_output_id, sizeof(record->map_output_id), "%s", output_id);
    }
    record->map_output_generation = output_generation;
    record->map_commit_sequence = commit_sequence;
}

const char *flip_result_name(flip_result result)
{
    switch (result) {
    case FLIP_SUCCESS:
        return "success";
    case FLIP_FAILED:
        return "failed";
    case FLIP_TEST_ONLY:
        return "test_only";
    case FLIP_MISSING:
        return "missing";
    case FLIP_VBLANK_ONLY:
        return "vblank_only";
    case FLIP_LOGICAL_COMPLETE:
        return "logical_complete";
    case FLIP_RENDER_COMPLETE:
        return "render_complete";
    case FLIP_UNKNOWN:
        return "unknown";
    default:
        return "unknown";
    }
}

static int source_keys_match(const presentation_evidence *record)
{
    if (record->map_src_instance_generation != record->src_instance_generation ||
        record->map_src_object_id != record->src_object_id ||
        record->map_src_object_generation != record->src_object_generation ||
        record->map_src_frame_sequence != record->src_frame_sequence ||
        record->map_src_has_present_id != record->src_has_present_id) {
        return 0;
    }
    if (record->src_has_present_id &&
        record->map_src_present_id != record->src_present_id) {
        return 0;
    }
    return 1;
}

int evidence_presentation_confirmed(const presentation_evidence *record)
{
    if (record == NULL || !record->has_authority || !record->has_mapping) {
        return 0;
    }
    if (record->output_id[0] == '\0' ||
        strcmp(record->output_id, record->map_output_id) != 0) {
        return 0;
    }
    if (record->output_generation == 0 ||
        record->output_generation != record->map_output_generation) {
        return 0;
    }
    if (record->accepted_commit_sequence == 0 ||
        record->accepted_commit_sequence != record->map_commit_sequence) {
        return 0;
    }
    if (record->flip != FLIP_SUCCESS) {
        return 0;
    }
    if (!record->has_vblank || record->vblank_sequence == 0) {
        return 0;
    }
    if (!record->has_time || record->monotonic_time_ns == 0) {
        return 0;
    }
    if (!record->has_source || !record->has_snapshot) {
        return 0;
    }
    if (record->src_instance_generation == 0 || record->src_object_id == 0 ||
        record->src_object_generation == 0 || record->src_frame_sequence == 0) {
        return 0;
    }
    if (!record->source_is_frame &&
        (!record->src_has_present_id || record->src_present_id == 0)) {
        return 0;
    }
    if (record->source_is_frame && record->src_has_present_id &&
        record->src_present_id == 0) {
        return 0;
    }
    if (!source_keys_match(record)) {
        return 0;
    }
    if (record->token == 0 || record->render_device_id == 0 ||
        record->device_generation == 0) {
        return 0;
    }
    if (record->buf_instance_generation != record->src_instance_generation) {
        return 0;
    }
    if (!record->source_is_frame &&
        (record->buffer_id == 0 || record->buffer_generation == 0)) {
        return 0;
    }
    return 1;
}

static void print_source_object(const presentation_evidence *record, int mapping,
                                char *buffer, size_t capacity)
{
    uint64_t instance_generation = mapping ? record->map_src_instance_generation
                                           : record->src_instance_generation;
    uint64_t object_id = mapping ? record->map_src_object_id : record->src_object_id;
    uint64_t object_generation =
        mapping ? record->map_src_object_generation : record->src_object_generation;
    uint64_t frame_sequence =
        mapping ? record->map_src_frame_sequence : record->src_frame_sequence;
    int has_present_id =
        mapping ? record->map_src_has_present_id : record->src_has_present_id;
    uint64_t present_id = mapping ? record->map_src_present_id : record->src_present_id;
    char present[64];
    if (has_present_id) {
        snprintf(present, sizeof(present), "%llu", (unsigned long long)present_id);
    } else {
        snprintf(present, sizeof(present), "null");
    }
    snprintf(buffer, capacity,
             "{\"instance_generation\":%llu,\"object_id\":%llu,"
             "\"object_generation\":%llu,\"frame_sequence\":%llu,"
             "\"present_id\":%s}",
             (unsigned long long)instance_generation, (unsigned long long)object_id,
             (unsigned long long)object_generation, (unsigned long long)frame_sequence,
             present);
}

void evidence_json(const presentation_evidence *record, char *buffer, size_t capacity)
{
    char source[256];
    char mapped_source[256];
    print_source_object(record, 0, source, sizeof(source));
    print_source_object(record, 1, mapped_source, sizeof(mapped_source));
    snprintf(buffer, capacity,
             "{\"kind\":\"output_authority\",\"presented\":%s,"
             "\"output_id\":\"%s\",\"output_generation\":%llu,"
             "\"accepted_commit_sequence\":%llu,\"flip_result\":\"%s\","
             "\"vblank_present\":%s,\"vblank_sequence\":%llu,"
             "\"monotonic_time_present\":%s,\"monotonic_time_ns\":%llu,"
             "\"source_kind\":\"%s\",\"source\":%s,"
             "\"snapshot\":{\"instance_generation\":%llu,\"buffer_id\":%llu,"
             "\"buffer_generation\":%llu,\"token\":%llu,\"render_device_id\":%llu,"
             "\"device_generation\":%llu},"
             "\"mapping\":{\"output_id\":\"%s\",\"output_generation\":%llu,"
             "\"commit_sequence\":%llu,\"source\":%s}}",
             evidence_presentation_confirmed(record) ? "true" : "false",
             record->output_id, (unsigned long long)record->output_generation,
             (unsigned long long)record->accepted_commit_sequence,
             flip_result_name(record->flip),
             record->has_vblank ? "true" : "false",
             (unsigned long long)record->vblank_sequence,
             record->has_time ? "true" : "false",
             (unsigned long long)record->monotonic_time_ns,
             record->source_is_frame ? "frame" : "buffer", source,
             (unsigned long long)record->buf_instance_generation,
             (unsigned long long)record->buffer_id,
             (unsigned long long)record->buffer_generation,
             (unsigned long long)record->token,
             (unsigned long long)record->render_device_id,
             (unsigned long long)record->device_generation, record->map_output_id,
             (unsigned long long)record->map_output_generation,
             (unsigned long long)record->map_commit_sequence, mapped_source);
}

static void fill_valid_record(presentation_evidence *record)
{
    evidence_init(record);
    record->has_authority = 1;
    snprintf(record->output_id, sizeof(record->output_id), "card1-HDMI-A-2");
    record->output_generation = 1;
    record->accepted_commit_sequence = 7;
    record->flip = FLIP_SUCCESS;
    record->has_vblank = 1;
    record->vblank_sequence = 25892760;
    record->has_time = 1;
    record->monotonic_time_ns = 863095867272000ull;
    evidence_set_source(record, 1, 1, 2, 5, 1, 9, 0);
    evidence_set_snapshot(record, 1, 3, 1, 42, 57984, 1);
    evidence_set_mapping(record, "card1-HDMI-A-2", 1, 7);
}

static int expect_rejected(FILE *out, const char *name, const presentation_evidence *record)
{
    int confirmed = evidence_presentation_confirmed(record);
    fprintf(out, "NEGATIVE %s: presented=%s %s\n", name, confirmed ? "true" : "false",
            confirmed ? "FAIL" : "PASS");
    return confirmed ? 1 : 0;
}

int evidence_self_test_negatives(FILE *out)
{
    int failures = 0;
    presentation_evidence record;

    fill_valid_record(&record);
    if (!evidence_presentation_confirmed(&record)) {
        fprintf(out, "NEGATIVE positive_control: presented=false FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE positive_control: presented=true PASS\n");
    }

    fill_valid_record(&record);
    record.flip = FLIP_LOGICAL_COMPLETE;
    record.has_authority = 0;
    failures += expect_rejected(out, "logical_complete_only", &record);

    fill_valid_record(&record);
    record.has_authority = 0;
    failures += expect_rejected(out, "missing_authority_record", &record);

    fill_valid_record(&record);
    record.has_vblank = 0;
    record.vblank_sequence = 0;
    failures += expect_rejected(out, "missing_vblank", &record);

    fill_valid_record(&record);
    record.has_time = 0;
    record.monotonic_time_ns = 0;
    failures += expect_rejected(out, "missing_monotonic_time", &record);

    fill_valid_record(&record);
    record.flip = FLIP_VBLANK_ONLY;
    failures += expect_rejected(out, "vblank_only_without_flip", &record);

    fill_valid_record(&record);
    record.flip = FLIP_RENDER_COMPLETE;
    failures += expect_rejected(out, "render_complete_only", &record);

    fill_valid_record(&record);
    record.flip = FLIP_TEST_ONLY;
    record.has_vblank = 0;
    record.has_time = 0;
    failures += expect_rejected(out, "test_only_commit", &record);

    fill_valid_record(&record);
    record.flip = FLIP_FAILED;
    failures += expect_rejected(out, "failed_flip", &record);

    fill_valid_record(&record);
    record.flip = FLIP_UNKNOWN;
    record.has_vblank = 0;
    record.has_time = 0;
    failures += expect_rejected(out, "unknown_flip_result", &record);

    fill_valid_record(&record);
    record.map_output_generation++;
    failures += expect_rejected(out, "output_generation_mismatch", &record);

    fill_valid_record(&record);
    record.map_commit_sequence++;
    failures += expect_rejected(out, "commit_sequence_mismatch", &record);

    fill_valid_record(&record);
    record.map_src_frame_sequence++;
    failures += expect_rejected(out, "source_key_mismatch", &record);

    fill_valid_record(&record);
    record.map_output_id[0] = '\0';
    failures += expect_rejected(out, "output_id_mismatch", &record);

    fill_valid_record(&record);
    record.buffer_id = 0;
    failures += expect_rejected(out, "missing_buffer_key", &record);

    fill_valid_record(&record);
    record.has_source = 0;
    failures += expect_rejected(out, "serial_only_without_source_key", &record);

    fill_valid_record(&record);
    record.output_generation = 0;
    record.map_output_generation = 0;
    failures += expect_rejected(out, "zero_output_generation", &record);

    return failures;
}
