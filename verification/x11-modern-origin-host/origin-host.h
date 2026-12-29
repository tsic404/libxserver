/*
 * Shared records and constants for the standalone X11 connection-origin host.
 *
 * The fixture links only the installed libxserver.so and public header and
 * never reads the build tree.  It creates one ABI v2 instance with
 * core_modern | present_software (mask 0x9), exposes one real
 * xauth-authenticated X11 endpoint, and adopts two application connections
 * with xsv_adopt_application_ref_v2.  Every dequeue uses
 * xsv_next_event_origin_v2 so the D/U evidence carries the fixed
 * window/connection attribution required by TC-V2-ORIGIN.
 */
#ifndef ORIGIN_HOST_H
#define ORIGIN_HOST_H

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#include "identity.h"

#define ORIGIN_HOST_COOKIE_BYTES 32
#define ORIGIN_HOST_TEXT_BYTES 256
#define ORIGIN_HOST_NAME_BYTES 128
#define ORIGIN_HOST_PATH_BYTES 256

/* The frozen desktop-bridge wire profile plus xi2_modern for the real host
 * input path (bits 0, 3 and 6). */
#define ORIGIN_HOST_ENABLED_PROFILES 0x49ULL
#define ORIGIN_HOST_INPUT_SOURCE "linux_evdev_host_input_v2"
#define ORIGIN_HOST_OUTPUT_PATH "drm_kms_atomic_page_flip"
#define ORIGIN_HOST_FLIP_SUCCESS 1
#define ORIGIN_HOST_INPUT_RECORD_LIMIT 512
#define ORIGIN_HOST_INPUT_GRANT_LIMIT 8

typedef struct {
    uint64_t sequence;
    uint32_t device_id;
    uint32_t detail;
    char device[ORIGIN_HOST_NAME_BYTES];
    char event_node[ORIGIN_HOST_PATH_BYTES];
    char source[ORIGIN_HOST_NAME_BYTES];
    char provenance[32];
} origin_input_grant_record;

typedef struct {
    uint64_t sequence;
    int pointer;
    uint32_t device_id;
    char device[ORIGIN_HOST_NAME_BYTES];
    char event_node[ORIGIN_HOST_PATH_BYTES];
    uint16_t type;
    uint16_t code;
    int32_t value;
} origin_input_evdev_record;

typedef struct {
    uint64_t sequence;
    uint64_t evdev_first;
    uint64_t evdev_last;
    uint32_t kind;
    uint32_t device_id;
    int32_t root_x;
    int32_t root_y;
    uint32_t detail;
    uint64_t time_ms;
    int has_target;
    char target_role[ORIGIN_HOST_NAME_BYTES];
    int target_pid;
    uint64_t target_connection_ref;
    uint64_t arrival_sequence;
} origin_input_submit_record;

typedef struct {
    uint64_t sequence;
    char role[ORIGIN_HOST_NAME_BYTES];
    int pid;
    uint64_t connection_ref;
    int pointer;
    int motion;
    int press;
    uint32_t button;
    uint32_t keyval;
    int root_x;
    int root_y;
    char name[32];
} origin_input_arrival_record;

/* One authenticated application connection with its connection reference and
 * the origin attribution observed for its window and presentation chain. */
typedef struct {
    int valid;
    char role[ORIGIN_HOST_NAME_BYTES];
    char startup_id[ORIGIN_HOST_NAME_BYTES];
    int startup_is_fixture_only;
    int session_launch_id_claimed;
    int getlaunch_required;
    int pid;
    int fd_count;
    int fds[8];
    int authenticated;
    uint64_t instance_generation;
    uint64_t connection_ref;
    int ref_state_before_setup;
    int ref_state_active;
    int ref_state_after_close;

    uint64_t window_xid;
    int window_xid_valid;
    uint64_t window_generation;
    int window_generation_present;
    int window_x;
    int window_y;
    int window_width;
    int window_height;

    int surface_upsert_origin_present;
    uint64_t surface_upsert_owner_ref;
    uint64_t surface_upsert_request_ref;

    int frame_origin_present;
    uint64_t frame_owner_ref;
    uint64_t frame_request_ref;
    uint64_t frame_window_generation;
    int frame_presented_ok;
    int frame_presented_after_input;
    uint64_t frame_token;
    uint64_t frame_pixel_digest;
    uint32_t frame_width;
    uint32_t frame_height;
    uint32_t frame_format;
    uint32_t frame_stride;
    uint64_t frame_byte_len;

    int destroy_origin_present;
    uint64_t destroy_owner_ref;
    uint64_t destroy_request_ref;
    uint64_t destroy_window_generation;

    int text_match;
    int key_events;
    int changed_events;
    int input_completed;
    int input_host_records;
    int input_evdev_events;
    int visible_text;
    char text[ORIGIN_HOST_TEXT_BYTES];

    /* Physical output authority observed for this connection's frame. */
    int frame_output_authority_present;
    char frame_output_id[ORIGIN_HOST_NAME_BYTES];
    uint64_t frame_output_generation;
    uint64_t frame_output_commit_sequence;
    int frame_output_flip_result;
    uint64_t frame_output_vblank_sequence;
    uint64_t frame_output_monotonic_ns;
    uint64_t frame_output_token;
    uint64_t frame_output_pixel_digest;
    uint64_t frame_output_owner_ref;
    uint64_t frame_output_window_generation;
    uint64_t frame_output_instance_generation;
    uint64_t frame_output_object_id;
    uint64_t frame_output_object_generation;
    uint64_t frame_output_frame_sequence;
} origin_connection;

/*
 * The fixture evidence state.  The validator is the single gate that decides
 * whether the run proves TC-V2-ORIGIN D and U: every field must come from the
 * real application logs, real origin-bearing dequeues and real presentation
 * receipts, not wire probes or synthesized records.
 */
typedef struct {
    int deployment_identity_present;
    host_identity identity;

    int endpoint_present;
    char endpoint_kind[ORIGIN_HOST_NAME_BYTES];
    char endpoint_socket[ORIGIN_HOST_PATH_BYTES];
    char endpoint_display[32];
    char endpoint_cookie_id[128];
    char endpoint_xauth[ORIGIN_HOST_PATH_BYTES];

    int instance_present;
    uint32_t abi_version_v1;
    uint32_t abi_version_v2;
    uint64_t enabled_profiles;
    uint64_t instance_generation;

    origin_connection app_a;
    origin_connection app_b;
    origin_connection app_a_restart;

    /* B must keep its identity and presentation attribution across A's close
     * and restart; the host snapshots these fields before and after. */
    uint64_t app_b_window_xid_before;
    uint64_t app_b_window_generation_before;
    uint64_t app_b_ref_before;
    uint64_t app_b_frame_owner_before;
    char app_b_text_before[ORIGIN_HOST_TEXT_BYTES];
    int app_b_attribution_unchanged;

    int restart_same_entry;
    int old_ref_stale_after_restart;
    int new_ref_differs_from_old;
    int old_ref_rejected_for_new_window;

    int origin_dequeue_records;
    int window_request_origin_records;
    int surface_upsert_origin_records;
    int frame_origin_records;
    int surface_destroy_origin_records;

    /* Real input acquisition and the authorized host-input path. */
    char input_source_kind[ORIGIN_HOST_NAME_BYTES];
    int input_device_present;
    char input_keyboard_device[ORIGIN_HOST_NAME_BYTES];
    char input_pointer_device[ORIGIN_HOST_NAME_BYTES];
    int input_evdev_raw_events;
    int input_evdev_key_events;
    int input_evdev_pointer_events;
    int input_host_input_records;
    int input_granted_devices;
    int input_injected_events;
    char input_provenance[32];
    int input_grant_count;
    origin_input_grant_record input_grants[ORIGIN_HOST_INPUT_GRANT_LIMIT];
    int input_evdev_count;
    origin_input_evdev_record input_evdev[ORIGIN_HOST_INPUT_RECORD_LIMIT];
    int input_submit_count;
    origin_input_submit_record input_submits[ORIGIN_HOST_INPUT_RECORD_LIMIT];
    int input_arrival_count;
    origin_input_arrival_record input_arrivals[ORIGIN_HOST_INPUT_RECORD_LIMIT];
    int input_matched_chains;
    int input_unique_chains;
    int input_unmatched_chains;

    /* Real KMS output authority; a reader-lease settlement is not enough. */
    int output_path_present;
    char output_path_kind[ORIGIN_HOST_NAME_BYTES];
    char output_card_path[ORIGIN_HOST_PATH_BYTES];
    char output_id[ORIGIN_HOST_NAME_BYTES];
    uint64_t output_generation;
    int output_authority_records;
    int output_presented_frames;
    int output_lease_only_frames;
    int output_out_fence_supported;
    int output_out_fence_frames;
    int output_out_fence_received;
    int output_out_fence_closed;
    int output_fd_count_initial;
    int output_fd_count_last;
    int output_fd_count_high;
    int output_fd_leaks;

    int app_operation_records;
    int wire_probe_only;
    int synthetic_events;
    int screenshot_only;
    int display_only;
} origin_evidence;

void origin_evidence_init(origin_evidence *evidence);
void origin_evidence_set_connection(origin_evidence *evidence,
                                    origin_connection *connection, const char *role,
                                    const char *startup_id, int pid, int fd,
                                    uint64_t instance_generation, uint64_t ref);
void origin_evidence_set_app_text(origin_evidence *evidence,
                                  origin_connection *connection, const char *text);
int origin_evidence_same_instance(const origin_evidence *evidence);
int origin_evidence_confirmed(const origin_evidence *evidence);
int origin_evidence_self_test_negatives(FILE *out);
void origin_evidence_json(const origin_evidence *evidence, char *buffer, size_t capacity);

/* Human-readable and machine-readable output shared by the fixture. */
void host_emit_evidence(FILE *record, const char *line);
void host_fail(const char *format, ...);

#endif /* ORIGIN_HOST_H */
